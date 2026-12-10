//! **Where a kernel test leg's time went, written down by the program that spent it** (milestone
//! 807 (the kernel suite reports what each test cost), §254 (a gate prints what each item cost)).
//!
//! For every booted test image, from the guest's own record (`crates/test_times`), it stamps the
//! child's stdout into four host phases (`build`, `boot`, `suite`, `exit`), proves every announced
//! test has exactly one time line, and holds the guest's sum inside [`ClockCheck`]'s band, since on
//! x86_64 the clock is a TSC calibrated once (milestone 571 (the x86 boot calibrates the TSC once,
//! and can be wrong by 4x)). A gap or a lying clock fails the leg. The rows go to the file at
//! [`record_path`], which CI uploads and [`summary`] turns into the step summary (§254, Fork 3).
//! See nifeos/record:notes/kernel-suite-time.md, "How the record is taken".

//! # The file
//!
//! A header line, then rows of five tab-separated fields (shown here with ` | ` for the tabs):
//! ```text
//! leg | image | kind | name | milliseconds
//! riscv64 | system_tests | phase | suite | 129034
//! riscv64 | system_tests | test | system_tests::display_tests::a_bitmap_font | 9912
//! ```
//! `leg` is the architecture plus what makes the boot another machine (`cpu=rva23s64`, `iommu=amd`,
//! `ovmf`, `root-port`). `kind` is `phase`, `test`, or a gate's own (milestone 808); skip unknowns.

//! # EXAMPLES
//!
//! ```text
//! $ cargo xtask test --arch riscv64
//! ...
//! time-record: riscv64 system_tests: 320 tests, guest 127.4 s against host 129.0 s (0.99)
//! $ cargo xtask time-summary target/time-record.tsv >> "$GITHUB_STEP_SUMMARY"
//! ```

//! # BUGS
//!
//! - **Under `--hvf` nothing is recorded.** That leg reads its own transcript (`hvf_kernel_leg`)
//!   and never runs in CI.
//! - **A filtered run (`--test`) is not recorded either**, apart from x86_64's one-test root-port
//!   boot, part of every unfiltered run. The person chasing one test has the figure on screen.
//! - **The phases are host wall time on a shared runner**, so one run is a premise check and not a
//!   baseline. Milestone 808's daily record takes medians.
//! - **`build` includes QEMU's start-up**, under a second against tens of seconds of cargo.
//!
//! Name: provisional (milestone 807's lane, 2026-10-07 UTC), the module, the `time-summary`
//! subcommand, the `NIFE_TIME_RECORD` variable and the file's default name alike. §254 left every
//! name in this design to a separate ratification.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::host::{selected_by, workspace_root};

/// One line of the child's stdout, with how long after the spawn it arrived.
#[derive(Clone, Debug)]
pub(crate) struct Stamped {
    pub(crate) at: Duration,
    pub(crate) text: String,
}

/// **The host watchdog's grace: how long past a test's own budget the host ends the boot itself.**
/// [`Watch::wait`] and [`Watch::enforce`] kill QEMU's whole tree once the running stage passes
/// [`bound_for`]. The guest's two watchdogs (`kernel/src/testing.rs`) both run off the boot core's
/// timer interrupt, so this backstop needs nothing from the guest (nifeos/record:notes/scheduler.md). The grace
/// lets the guest's own ceiling, whose report says more, exit first. A test's bound is its guest
/// backstop (`test_times::backstop_seconds_for`) plus the grace, 420 s by default, because the
/// guest's budget counts ticks and a loaded host stretches it; boot and exit keep the 90 s default
/// plus the grace, 150 s. See nifeos/record:notes/kernel-suite-time.md, "How the record is
/// taken".
/// # BUGS
/// - **`build` is not bounded**: a cold build is minutes, so only CI's `timeout-minutes` covers it.
/// - **The `--hvf` leg is not watched.** It trusts the guest's watchdogs, by hand on a laptop.
pub(crate) const HOST_GRACE_SECONDS: u64 = 60;

/// **Where a booted image's transcript has got to**, as the host watchdog reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Spawned, and nothing on stdout yet: cargo building the image and QEMU starting. Unbounded.
    Build,
    /// The guest has printed, and no test has started.
    Boot,
    /// The test this `test <path> ... ` line announced.
    Test(String),
    /// `test result:` has printed; the guest should be exiting.
    Exit,
}

/// The stage a transcript line moves to, or `None` when the line does not move it. Read on whole
/// lines and on the unfinished tail of the last chunk, because the runner prints `test <path> ... `
/// with no newline and a test that hangs never adds one.
fn stage_after(line: &str) -> Option<Stage> {
    let line = line.trim_end_matches('\r');
    if line.starts_with("test result:") {
        return Some(Stage::Exit);
    }
    announced_test(line).map(|path| Stage::Test(path.to_string()))
}

/// **The host's bound on one stage**, or `None` for [`Stage::Build`]. A test gets its guest
/// wall-clock backstop (`test_times`, the same table the kernel's ceiling reads) plus
/// [`HOST_GRACE_SECONDS`];
/// `Boot` and `Exit` get the default budget plus the grace, and the slowest of either measured in
/// CI on 2026-10-11 was 1.8 s.
pub(crate) fn bound_for(stage: &Stage) -> Option<Duration> {
    let seconds = match stage {
        Stage::Build => return None,
        Stage::Boot | Stage::Exit => test_times::DEFAULT_BUDGET_SECONDS,
        Stage::Test(path) => test_times::backstop_seconds_for(path),
    };
    Some(Duration::from_secs(seconds + HOST_GRACE_SECONDS))
}

/// What the reader thread shares with the waiter: the stage and when it began.
struct Progress {
    stage: Stage,
    since: Instant,
}

impl Progress {
    /// Advance past one line (or the unfinished tail of one) of `text`, read at `now`.
    ///
    /// The first line of any kind ends [`Stage::Build`]. Every announced test restarts the clock,
    /// the same path included: a repeated run (`--repeat`, `NIFE_TEST_REPEAT`) announces one test
    /// many times, and each is a new test with its own budget, not one test running for the sum of
    /// them. `now` is a parameter so the host test can drive this without a real clock.
    fn advance(&mut self, text: &str, now: Instant) {
        let next = match stage_after(text) {
            Some(next) => next,
            None if self.stage == Stage::Build => Stage::Boot,
            None => return,
        };
        if self.stage != next || matches!(next, Stage::Test(_)) {
            self.stage = next;
            self.since = now;
        }
    }

    /// The running stage, if it has run past `bound` by `now`.
    fn overrun(&self, bound: fn(&Stage) -> Option<Duration>, now: Instant) -> Option<Overrun> {
        let bound = bound(&self.stage)?;
        let ran = now.saturating_duration_since(self.since);
        (ran > bound).then(|| Overrun {
            stage: self.stage.clone(),
            ran,
            bound,
        })
    }
}

/// A stage that ran past its bound, for the failure line.
#[derive(Debug)]
pub(crate) struct Overrun {
    pub(crate) stage: Stage,
    pub(crate) ran: Duration,
    pub(crate) bound: Duration,
}

impl Overrun {
    /// The failure line: who (the leg, which starts with the architecture, and the image), what,
    /// how long it ran and against what bound.
    pub(crate) fn message(&self, who: &str) -> String {
        let what = match &self.stage {
            Stage::Test(path) => format!("test {path}"),
            Stage::Boot => "the boot, before its first test".to_string(),
            Stage::Exit => "the exit, after `test result:`".to_string(),
            Stage::Build => "the build".to_string(),
        };
        format!(
            "HOST WATCHDOG: {who}: {what} ran {} s, past its {} s bound (its guest backstop plus \
             {HOST_GRACE_SECONDS} s). The guest's own watchdogs did not end it, which they do from the \
             boot core's timer interrupt, so suspect that interrupt first. QEMU and its harness are \
             killed. See HOST_GRACE_SECONDS in xtask/src/time_record.rs.",
            self.ran.as_secs(),
            self.bound.as_secs(),
        )
    }
}

/// The reader that passes a child's stdout through and stamps each line. Spawned beside the child;
/// [`Watch::finish`] joins it once the child has exited. It also keeps the [`Stage`] the host
/// watchdog reads.
pub(crate) struct Watch {
    started: Instant,
    reader: JoinHandle<Vec<Stamped>>,
    progress: Arc<Mutex<Progress>>,
    bound: fn(&Stage) -> Option<Duration>,
}

impl Watch {
    /// Spawn `command` with its stdout piped through this process's stdout, bounded by
    /// [`bound_for`].
    ///
    /// **The bytes are copied the moment they arrive, not a line at a time**, so a test that hangs
    /// after printing `test x ... ` shows that line live, exactly as it did when the child
    /// inherited stdout. Only the stamping waits for a newline.
    pub(crate) fn spawn(command: &mut Command) -> std::io::Result<(Child, Watch)> {
        Self::spawn_bounded(command, bound_for)
    }

    /// [`Watch::spawn`] with another bound, so the host test can watch one fire in a second.
    pub(crate) fn spawn_bounded(
        command: &mut Command,
        bound: fn(&Stage) -> Option<Duration>,
    ) -> std::io::Result<(Child, Watch)> {
        let started = Instant::now();
        let mut child = command.stdout(Stdio::piped()).spawn()?;
        let mut out = child.stdout.take().expect("stdout was piped");
        let progress = Arc::new(Mutex::new(Progress {
            stage: Stage::Build,
            since: started,
        }));
        let shared = Arc::clone(&progress);
        let reader = std::thread::spawn(move || {
            let mut lines = Vec::new();
            let mut partial = Vec::new();
            let mut buf = [0u8; 8192];
            let stdout = std::io::stdout();
            let advance = |text: &str| {
                shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .advance(text, Instant::now());
            };
            loop {
                let n = match out.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let mut lock = stdout.lock();
                let _ = lock.write_all(&buf[..n]);
                let _ = lock.flush();
                drop(lock);
                let at = started.elapsed();
                for &b in &buf[..n] {
                    if b == b'\n' {
                        let text = String::from_utf8_lossy(&partial).into_owned();
                        advance(&text);
                        lines.push(Stamped { at, text });
                        partial.clear();
                    } else {
                        partial.push(b);
                    }
                }
                if !partial.is_empty() {
                    advance(&String::from_utf8_lossy(&partial));
                }
            }
            if !partial.is_empty() {
                lines.push(Stamped {
                    at: started.elapsed(),
                    text: String::from_utf8_lossy(&partial).into_owned(),
                });
            }
            lines
        });
        Ok((
            child,
            Watch {
                started,
                reader,
                progress,
                bound,
            },
        ))
    }

    /// The stage that has run past its bound, if one has.
    fn overrun(&self) -> Option<Overrun> {
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .overrun(self.bound, Instant::now())
    }

    /// **One look by the host watchdog**, for a caller that already polls its child (the scanout
    /// referee's loop). If the running stage is past its bound, print the failure line naming
    /// `who` (the leg, then the image), kill the child and everything under it, and return `true`:
    /// the caller must then treat the child as failed.
    pub(crate) fn enforce(&self, child: &mut Child, who: &str) -> bool {
        let Some(overrun) = self.overrun() else {
            return false;
        };
        eprintln!();
        eprintln!("{}", overrun.message(who));
        kill_tree(child);
        true
    }

    /// Wait for the child under the host watchdog. `None` when the watchdog ended it, or the wait
    /// itself failed; either is a failed image.
    pub(crate) fn wait(&self, child: &mut Child, who: &str) -> Option<ExitStatus> {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) => {}
                Err(e) => {
                    eprintln!("waiting for the test child failed: {e}");
                    return None;
                }
            }
            if self.enforce(child, who) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Join the reader once the child has exited, and say when that was.
    pub(crate) fn finish(self) -> (Vec<Stamped>, Duration) {
        let exited = self.started.elapsed();
        let lines = self.reader.join().unwrap_or_default();
        (lines, exited)
    }
}

/// **Kill `child` and every process under it**, deepest first, and reap it.
///
/// The child is cargo (or the UEFI runner script), and QEMU is its grandchild: cargo runs the
/// runner script, which runs QEMU. Killing cargo alone orphans QEMU, which then holds the disk
/// images and a core until somebody finds it (nifeos/record:notes/qemu.md; milestone 663 (bound the host pass, so a test that spins fails instead of running for days) records rustdoc's
/// runners surviving five days the same way). So the tree is collected with `pgrep -P` before
/// anything is signaled, sent SIGTERM (QEMU exits cleanly on it), given five seconds, and then
/// sent SIGKILL. Not a process group: cargo stays in ours, so a Ctrl-C at the terminal still
/// reaches the whole tree as it always has.
pub(crate) fn kill_tree(child: &mut Child) {
    let mut tree = vec![child.id()];
    let mut i = 0;
    while i < tree.len() {
        if let Some(out) = crate::host::capture("pgrep", &["-P", &tree[i].to_string()]) {
            tree.extend(out.split_whitespace().filter_map(|p| p.parse::<u32>().ok()));
        }
        i += 1;
    }
    let signal = |sig: &str| {
        for pid in tree.iter().rev() {
            let _ = Command::new("kill")
                .args([sig, &pid.to_string()])
                .stderr(Stdio::null())
                .status();
        }
    };
    signal("-TERM");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // The grandchildren too, whether or not the child went: a runner that exits on SIGTERM can
    // still leave a QEMU that ignored it.
    signal("-KILL");
    let _ = child.wait();
}

/// `cargo <args>` for one test image, timed and recorded. The drop-in for `run("cargo", args)` on
/// an unfiltered kernel leg: the verdict is the child's, and then this module's two checks.
pub(crate) fn cargo_test(leg: &str, image: &str, args: &[&str]) -> bool {
    let (mut child, watch) = match Watch::spawn(Command::new("cargo").args(args)) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("failed to run cargo: {e}");
            return false;
        }
    };
    let who = format!("{leg} {image}");
    let ok = watch.wait(&mut child, &who).is_some_and(|s| s.success());
    let (lines, exited) = watch.finish();
    account(leg, image, &lines, exited, ok) && ok
}

/// The leg's name for the record: the architecture, then whatever in the environment makes this a
/// different machine from the plain one. Read from the same variables the runners read, so the
/// record cannot name a machine the boot did not have.
pub(crate) fn leg(arch: &str) -> String {
    let mut name = arch.to_string();
    if let Ok(cpu) = std::env::var("NIFE_CPU")
        && !cpu.is_empty()
    {
        name.push_str(" cpu=");
        name.push_str(&cpu);
    }
    // `0` is the runner's own default, the PLIC, so only `1` makes a different machine.
    if std::env::var("NIFE_AIA").is_ok_and(|aia| aia == "1") {
        name.push_str(" aia");
    }
    if let Ok(iommu) = std::env::var("NIFE_IOMMU")
        && !iommu.is_empty()
    {
        name.push_str(" iommu=");
        name.push_str(&iommu);
    }
    if let Ok(gic) = std::env::var("NIFE_GIC")
        && !gic.is_empty()
    {
        name.push_str(" gic=");
        name.push_str(&gic);
    }
    name
}

/// Where the rows go. `NIFE_TIME_RECORD` when it is set, and then the caller owns the file's
/// lifetime and rows are appended (`script/cpu-matrix` runs `cargo xtask test` once per model into
/// one file). Otherwise `target/time-record.tsv`, which [`start`] empties at the top of each
/// `cargo xtask test`.
pub(crate) fn record_path() -> PathBuf {
    match std::env::var_os("NIFE_TIME_RECORD") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => workspace_root().join("target/time-record.tsv"),
    }
}

/// Called once at the top of `cargo xtask test`: a run without `NIFE_TIME_RECORD` starts its own
/// file, so the default file always describes the last run and never a mixture.
pub(crate) fn start() {
    if std::env::var_os("NIFE_TIME_RECORD").is_none_or(|p| p.is_empty()) {
        let _ = std::fs::remove_file(record_path());
    }
}

/// The header line of the record file. A reader checks it before trusting the columns.
pub(crate) const HEADER: &str = "leg\timage\tkind\tname\tmilliseconds";

/// One row of the record file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) leg: String,
    pub(crate) image: String,
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) milliseconds: u64,
}

impl Row {
    fn tsv(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}",
            self.leg, self.image, self.kind, self.name, self.milliseconds
        )
    }

    fn parse(line: &str) -> Option<Row> {
        let mut f = line.split('\t');
        let row = Row {
            leg: f.next()?.to_string(),
            image: f.next()?.to_string(),
            kind: f.next()?.to_string(),
            name: f.next()?.to_string(),
            milliseconds: f.next()?.trim_end().parse().ok()?,
        };
        f.next().is_none().then_some(row)
    }
}

fn append(rows: &[Row]) {
    let path = record_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let fresh = std::fs::metadata(&path).map_or(true, |m| m.len() == 0);
    let mut file = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!("time-record: cannot open {}: {e}", path.display());
            return;
        }
    };
    let mut text = String::new();
    if fresh {
        text.push_str(HEADER);
        text.push('\n');
    }
    for row in rows {
        text.push_str(&row.tsv());
        text.push('\n');
    }
    if let Err(e) = file.write_all(text.as_bytes()) {
        eprintln!("time-record: cannot write {}: {e}", path.display());
    }
}

/// **The host pass's wall time**, as one `phase` row under leg `host` (milestone 808 (every gate
/// accounts for its time)). Milestone 663 (bound the host pass) takes its deadline from this
/// figure in the daily record. Named `suite` so the step summary's phase table shows it in the
/// column the kernel images use for the same idea.
pub(crate) fn host_pass(took: Duration) {
    append(&[Row {
        leg: "host".into(),
        image: "host crates".into(),
        kind: "phase".into(),
        name: "suite".into(),
        milliseconds: milliseconds(took),
    }]);
}

/// **A gate's own items, timed by its own framework** (milestone 808): `swish-check`'s lines,
/// one row each. Unlike the kernel suite, these writers do not own `target/time-record.tsv`: they
/// append only when `NIFE_TIME_RECORD` names a file, which CI sets, so a person running the check
/// at a laptop grows no file nobody uploads. `helpers/time_record.py` holds the same rule for the
/// writers that are not Rust. A tab or newline in a name becomes a space, since either would split
/// the row.
pub(crate) fn items(leg: &str, image: &str, kind: &str, took: &[(&str, Duration)]) {
    if std::env::var_os("NIFE_TIME_RECORD").is_none_or(|p| p.is_empty()) {
        return;
    }
    let rows: Vec<Row> = took
        .iter()
        .map(|(name, d)| Row {
            leg: leg.to_string(),
            image: image.to_string(),
            kind: kind.to_string(),
            name: name.replace(['\t', '\n', '\r'], " "),
            milliseconds: milliseconds(*d),
        })
        .collect();
    append(&rows);
}

/// What one image's transcript says, read once and checked.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Reading {
    /// The `running` line's count of selected tests.
    pub(crate) selected: Option<usize>,
    /// Stamps of the four markers the phases are cut at.
    pub(crate) first_line: Option<Duration>,
    pub(crate) running: Option<Duration>,
    pub(crate) heading: Option<Duration>,
    pub(crate) result: Option<Duration>,
    /// Test paths from `test <path> ... ` lines, in order.
    pub(crate) tests: Vec<String>,
    /// The guest's record, in order.
    pub(crate) record: Vec<(String, u64)>,
    /// Lines inside the block that did not parse, verbatim.
    pub(crate) malformed: Vec<String>,
    /// Whether the runner said it repeats the selected tests (`NIFE_TEST_REPEAT`).
    pub(crate) repeated: bool,
}

/// A transcript line that announces a test: `test <path> ... `, where the path is one `type_name`
/// (no spaces, at least one `::`). A test's own output that begins with "test " does not match
/// unless it also looks exactly like this.
fn announced_test(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("test ")?;
    let (path, _) = rest.split_once(" ... ")?;
    (path.contains("::") && !path.contains(char::is_whitespace)).then_some(path)
}

/// Read a stamped transcript into a [`Reading`].
pub(crate) fn read(lines: &[Stamped]) -> Reading {
    let mut r = Reading {
        first_line: lines.first().map(|l| l.at),
        ..Reading::default()
    };
    let mut in_block = false;
    for line in lines {
        let text = line.text.trim_end_matches('\r');
        if in_block {
            if text.is_empty() {
                in_block = false;
                continue;
            }
            match test_times::parse(text) {
                Ok(l) => r.record.push((l.path.to_string(), l.milliseconds)),
                Err(_) => r.malformed.push(text.to_string()),
            }
            continue;
        }
        if text == test_times::HEADING {
            in_block = true;
            r.heading = Some(line.at);
        } else if text.starts_with("test result:") {
            r.result = Some(line.at);
        } else if text.starts_with(test_times::REPEAT_ANNOUNCEMENT) {
            r.repeated = true;
        } else if let Some(path) = announced_test(text) {
            r.tests.push(path.to_string());
        } else if r.running.is_none()
            && let Some(n) = running_count(text)
        {
            r.selected = Some(n);
            r.running = Some(line.at);
        }
    }
    r
}

/// `N` from the runner's `running N tests`, or `K` from `running K of N tests (filter: ...)`.
fn running_count(line: &str) -> Option<usize> {
    if let Some(k) = selected_by(line) {
        return Some(k);
    }
    let rest = line.trim_start().strip_prefix("running ")?;
    let (count, rest) = rest.split_once(' ')?;
    (rest == "tests" || rest == "test")
        .then(|| count.parse().ok())
        .flatten()
}

/// Whether the record names exactly the tests the transcript ran. `Err` says what is missing or
/// extra, first few of each.
pub(crate) fn whole(r: &Reading) -> Result<(), String> {
    use std::collections::BTreeSet;
    // A filtered run that selected nothing in this image (`--test` names a test in the other
    // image) has no test to time, and the kernel prints no record for it.
    if r.heading.is_none() && r.selected == Some(0) && r.tests.is_empty() {
        return Ok(());
    }
    if r.heading.is_none() {
        return Err("the image printed no per-test time record".into());
    }
    if !r.malformed.is_empty() {
        return Err(format!(
            "{} record line(s) did not parse, the first {:?}",
            r.malformed.len(),
            r.malformed[0]
        ));
    }
    let ran: BTreeSet<&str> = r.tests.iter().map(String::as_str).collect();
    let timed: BTreeSet<&str> = r.record.iter().map(|(p, _)| p.as_str()).collect();
    let untimed: Vec<&&str> = ran.difference(&timed).take(3).collect();
    let unran: Vec<&&str> = timed.difference(&ran).take(3).collect();
    if !untimed.is_empty() || !unran.is_empty() {
        return Err(format!(
            "the record and the transcript disagree: ran but not timed {untimed:?}, timed but not \
             announced {unran:?}"
        ));
    }
    if let Some(n) = r.selected
        && n != r.record.len()
    {
        return Err(format!(
            "the runner selected {n} tests and the record has {} lines",
            r.record.len()
        ));
    }
    Ok(())
}

/// The band the guest's sum must sit in, around the host's span for the same tests.
///
/// The span (`running` line to the record's heading) holds the test bodies plus overhead, so the
/// sum sits below it, and above it only if the guest clock runs fast. Upper: the span plus 5% and
/// half a second. Lower: half the span less three seconds, far above the 25% a 4x TSC error gives.
/// Both are first guesses: every run prints its ratio, and a wrong band is widened here with the
/// run that showed it. See nifeos/record:notes/kernel-suite-time.md, "How the record is taken".
pub(crate) struct ClockCheck;

impl ClockCheck {
    const UPPER_RATIO: f64 = 1.05;
    const UPPER_SLACK_MILLISECONDS: f64 = 500.0;
    const LOWER_RATIO: f64 = 0.5;
    const LOWER_SLACK_MILLISECONDS: f64 = 3000.0;

    /// `Ok` when `guest_milliseconds` is honest against `host_milliseconds`, otherwise the sentence that says why not.
    pub(crate) fn judge(guest_milliseconds: u64, host_milliseconds: u64) -> Result<(), String> {
        let (g, h) = (guest_milliseconds as f64, host_milliseconds as f64);
        let high = h * Self::UPPER_RATIO + Self::UPPER_SLACK_MILLISECONDS;
        let low = h * Self::LOWER_RATIO - Self::LOWER_SLACK_MILLISECONDS;
        if g > high {
            return Err(format!(
                "the guest says its tests took {guest_milliseconds} ms but the host saw the suite take \
                 {host_milliseconds} ms: the guest clock runs fast (the bound is {high:.0} ms)"
            ));
        }
        if g < low {
            return Err(format!(
                "the guest says its tests took {guest_milliseconds} ms but the host saw the suite take \
                 {host_milliseconds} ms: the guest clock runs slow (the bound is {low:.0} ms)"
            ));
        }
        Ok(())
    }
}

fn milliseconds(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// The phases a reading supports, as rows. A phase whose end marker never came is left out rather
/// than written as a guess, so a failed boot records its `build` and nothing after.
fn phases(leg: &str, image: &str, r: &Reading, exited: Duration) -> Vec<Row> {
    let row = |name: &str, span: Duration| Row {
        leg: leg.to_string(),
        image: image.to_string(),
        kind: "phase".into(),
        name: name.into(),
        milliseconds: milliseconds(span),
    };
    let mut rows = vec![row("build", r.first_line.unwrap_or(exited))];
    if let (Some(first), Some(running)) = (r.first_line, r.running) {
        rows.push(row("boot", running.saturating_sub(first)));
        if let Some(result) = r.result {
            rows.push(row("suite", result.saturating_sub(running)));
            rows.push(row("exit", exited.saturating_sub(result)));
        }
    }
    rows
}

/// Read, check and record one image's transcript. Returns whether both checks held; a child that
/// failed is recorded as far as it got and judged by its own status, not by these checks.
pub(crate) fn account(
    leg: &str,
    image: &str,
    lines: &[Stamped],
    exited: Duration,
    child_ok: bool,
) -> bool {
    let r = read(lines);
    let mut rows = phases(leg, image, &r, exited);
    rows.extend(r.record.iter().map(|(path, milliseconds)| Row {
        leg: leg.to_string(),
        image: image.to_string(),
        kind: "test".into(),
        name: path.clone(),
        milliseconds: *milliseconds,
    }));
    append(&rows);
    if !child_ok {
        return true;
    }
    if let Err(why) = whole(&r) {
        eprintln!("time-record: {leg} {image}: {why}");
        return false;
    }
    let guest: u64 = r.record.iter().map(|(_, milliseconds)| milliseconds).sum();
    let host = match (r.running, r.heading) {
        (Some(a), Some(b)) => milliseconds(b.saturating_sub(a)),
        _ => 0,
    };
    let ratio = if host == 0 {
        0.0
    } else {
        guest as f64 / host as f64
    };
    eprintln!(
        "time-record: {leg} {image}: {} tests, guest {:.1} s against host {:.1} s ({ratio:.2})",
        r.record.len(),
        guest as f64 / 1000.0,
        host as f64 / 1000.0,
    );
    // Not judged on a repeated run: the runner's fixed cost between runs is most of the span for
    // a test of a few milliseconds (0.10 at 200 runs of a 5 ms test under OVMF).
    if r.repeated {
        eprintln!(
            "time-record: {leg} {image}: a repeated run, so the clock check is not applied (the \
             time between runs is the runner's, and the band is for single runs)"
        );
        return true;
    }
    if let Err(why) = ClockCheck::judge(guest, host) {
        eprintln!("time-record: {leg} {image}: {why}");
        eprintln!(
            "    The bounds are `ClockCheck` in xtask/src/time_record.rs. On x86_64 suspect the TSC \
             calibration first (milestone 571)."
        );
        return false;
    }
    true
}

/// `cargo xtask time-summary [file...]`: the record as markdown for a CI step summary (§254, Fork
/// 3). Per leg and image, the four phases; then the slowest tests and the slowest modules over the
/// whole file. Defaults to [`record_path`]. A missing file prints a line saying so and succeeds,
/// because the summary step runs `if: always()` and a job that failed before its first boot has
/// nothing to summarize.
pub(crate) fn summary() -> bool {
    let mut paths: Vec<PathBuf> = std::env::args().skip(2).map(PathBuf::from).collect();
    if paths.is_empty() {
        paths.push(record_path());
    }
    let mut rows = Vec::new();
    for path in &paths {
        match std::fs::read_to_string(path) {
            Ok(text) => match parse_file(&text) {
                Ok(mut r) => rows.append(&mut r),
                Err(why) => {
                    eprintln!("time-summary: {}: {why}", path.display());
                    return false;
                }
            },
            Err(_) => println!("No time record at `{}`.", path.display()),
        }
    }
    print!("{}", markdown(&rows));
    true
}

/// Read a record file. `Err` when the header is not [`HEADER`] or a row does not parse.
pub(crate) fn parse_file(text: &str) -> Result<Vec<Row>, String> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err("the first line is not the time record's header".into());
    }
    lines
        .enumerate()
        .filter(|(_, l)| !l.is_empty())
        .map(|(i, l)| Row::parse(l).ok_or(format!("row {} does not parse: {l:?}", i + 2)))
        .collect()
}

/// How many tests and modules the summary lists. Enough to name a drift's leaders; the artifact
/// has the rest.
const SLOWEST: usize = 15;

fn seconds(milliseconds: u64) -> String {
    format!("{:.1}", milliseconds as f64 / 1000.0)
}

/// The step summary's markdown for `rows`.
pub(crate) fn markdown(rows: &[Row]) -> String {
    let mut out = String::new();
    if rows.is_empty() {
        return out;
    }
    out.push_str("### Where this job's time went\n\n");
    out.push_str("Seconds: guest time for kernel tests, host wall time for everything else. The full record is this run's `time-record` artifact (milestones 807 and 808).\n\n");

    // Phases, one row per leg and image, in the order they ran.
    let mut order: Vec<(String, String)> = Vec::new();
    let mut phase: BTreeMap<(String, String, String), u64> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.kind == "phase") {
        let key = (r.leg.clone(), r.image.clone());
        if !order.contains(&key) {
            order.push(key);
        }
        *phase
            .entry((r.leg.clone(), r.image.clone(), r.name.clone()))
            .or_default() += r.milliseconds;
    }
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.kind == "test") {
        *counts.entry((r.leg.clone(), r.image.clone())).or_default() += 1;
    }
    if !order.is_empty() {
        out.push_str("| leg | image | tests | build | boot | suite | exit |\n|---|---|---:|---:|---:|---:|---:|\n");
    }
    for (leg, image) in &order {
        let get = |n: &str| {
            phase
                .get(&(leg.clone(), image.clone(), n.to_string()))
                .map_or("".to_string(), |&v| seconds(v))
        };
        out.push_str(&format!(
            "| {leg} | {image} | {} | {} | {} | {} | {} |\n",
            counts
                .get(&(leg.clone(), image.clone()))
                .copied()
                .unwrap_or(0),
            get("build"),
            get("boot"),
            get("suite"),
            get("exit"),
        ));
    }

    out.push_str(&slowest_items(rows));
    let mut tests: Vec<&Row> = rows.iter().filter(|r| r.kind == "test").collect();
    if tests.is_empty() {
        return out;
    }
    tests.sort_by_key(|r| std::cmp::Reverse(r.milliseconds));
    out.push_str("\n#### Slowest tests\n\n| seconds | leg | test |\n|---:|---|---|\n");
    for r in tests.iter().take(SLOWEST) {
        out.push_str(&format!(
            "| {} | {} | `{}` |\n",
            seconds(r.milliseconds),
            r.leg,
            r.name
        ));
    }

    let mut modules: BTreeMap<(String, String), (u64, usize)> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.kind == "test") {
        let module = r.name.rsplit_once("::").map_or(r.name.as_str(), |(m, _)| m);
        let e = modules
            .entry((r.leg.clone(), module.to_string()))
            .or_default();
        e.0 += r.milliseconds;
        e.1 += 1;
    }
    let mut modules: Vec<_> = modules.into_iter().collect();
    modules.sort_by_key(|m| std::cmp::Reverse(m.1.0));
    out.push_str(
        "\n#### Slowest modules\n\n| seconds | tests | leg | module |\n|---:|---:|---|---|\n",
    );
    for ((leg, module), (total, n)) in modules.iter().take(SLOWEST) {
        out.push_str(&format!(
            "| {} | {n} | {leg} | `{module}` |\n",
            seconds(*total)
        ));
    }
    out
}

/// The slowest rows of every kind but `phase` and `test`: a gate's own items (milestone 808), such
/// as `swish-check`'s lines, fuzz targets and re-falsified records. Empty when there are none.
fn slowest_items(rows: &[Row]) -> String {
    let mut items: Vec<&Row> = rows
        .iter()
        .filter(|r| r.kind != "phase" && r.kind != "test")
        .collect();
    if items.is_empty() {
        return String::new();
    }
    items.sort_by_key(|r| std::cmp::Reverse(r.milliseconds));
    let mut out = String::from(
        "\n#### Slowest items\n\n| seconds | kind | leg | image | item |\n|---:|---|---|---|---|\n",
    );
    for r in items.iter().take(SLOWEST) {
        out.push_str(&format!(
            "| {} | {} | {} | {} | `{}` |\n",
            seconds(r.milliseconds),
            r.kind,
            r.leg,
            r.image,
            r.name
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(milliseconds: u64, text: &str) -> Stamped {
        Stamped {
            at: Duration::from_millis(milliseconds),
            text: text.to_string(),
        }
    }

    fn transcript(times: &[(&str, u64)], host_span_milliseconds: u64) -> Vec<Stamped> {
        let mut v = vec![
            at(2000, "nife on riscv64"),
            at(3000, ""),
            at(3000, &format!("running {} tests", times.len())),
        ];
        for (name, _) in times {
            v.push(at(3100, &format!("test {name} ... ok")));
        }
        v.push(at(3000 + host_span_milliseconds, test_times::HEADING));
        for (name, milliseconds) in times {
            v.push(at(
                3000 + host_span_milliseconds,
                &test_times::Line {
                    milliseconds: *milliseconds,
                    path: name,
                }
                .to_string(),
            ));
        }
        v.push(at(3000 + host_span_milliseconds, ""));
        v.push(at(
            3001 + host_span_milliseconds,
            "test result: ok. 2 passed",
        ));
        v
    }

    #[test]
    fn a_whole_record_reads_and_passes_both_checks() {
        let t = transcript(
            &[("kernel::a::one", 4000), ("kernel::a::two", 5000)],
            10_000,
        );
        let r = read(&t);
        assert_eq!(r.selected, Some(2));
        assert_eq!(r.record.len(), 2);
        assert_eq!(whole(&r), Ok(()));
        assert_eq!(ClockCheck::judge(9000, 10_000), Ok(()));
        let p = phases("riscv64", "kernel", &r, Duration::from_millis(14_000));
        let names: Vec<_> = p
            .iter()
            .map(|r| (r.name.as_str(), r.milliseconds))
            .collect();
        assert_eq!(
            names,
            [
                ("build", 2000),
                ("boot", 1000),
                ("suite", 10_001),
                ("exit", 999)
            ]
        );
    }

    #[test]
    fn a_test_the_record_left_out_fails_the_gap_check() {
        let mut t = transcript(&[("kernel::a::one", 4), ("kernel::a::two", 5)], 100);
        t.retain(|l| l.text != "time 5 kernel::a::two");
        assert!(whole(&read(&t)).unwrap_err().contains("kernel::a::two"));
    }

    #[test]
    fn a_missing_block_and_a_malformed_line_both_fail() {
        let mut t = transcript(&[("kernel::a::one", 4)], 100);
        t.retain(|l| !l.text.starts_with("time"));
        assert!(
            whole(&read(&t))
                .unwrap_err()
                .contains("no per-test time record")
        );
        let mut t = transcript(&[("kernel::a::one", 4)], 100);
        for l in &mut t {
            if l.text == "time 4 kernel::a::one" {
                l.text = "time 4 kernel::a::one trailing".into();
            }
        }
        assert!(whole(&read(&t)).unwrap_err().contains("did not parse"));
    }

    #[test]
    fn a_filter_that_selected_nothing_needs_no_record() {
        let t = vec![
            at(2000, "nife on x86_64"),
            at(
                3000,
                "running 0 of 138 tests (filter: some_other_images_test)",
            ),
            at(3001, "test result: ok. 0 passed"),
        ];
        let r = read(&t);
        assert_eq!(r.selected, Some(0));
        assert_eq!(whole(&r), Ok(()));
    }

    #[test]
    fn a_test_line_with_its_own_output_still_names_the_test() {
        assert_eq!(
            announced_test("test kernel::x::y ... [12 s] ok"),
            Some("kernel::x::y")
        );
        assert_eq!(announced_test("test result: ok. 3 passed"), None);
        assert_eq!(announced_test("test the frobnicator ... ok"), None);
    }

    #[test]
    fn the_watchdog_reads_the_stage_from_the_transcript() {
        // The runner prints the name with no newline, so the unfinished line has to count.
        assert_eq!(
            stage_after("test system_tests::user::e1000e_tests::a_client ... "),
            Some(Stage::Test(
                "system_tests::user::e1000e_tests::a_client".into()
            ))
        );
        assert_eq!(
            stage_after("test result: ok. 3 passed\r"),
            Some(Stage::Exit)
        );
        assert_eq!(
            stage_after("  user thread 4 killed: vector 14 (page fault)"),
            None
        );
        assert_eq!(stage_after("test the frobnicator ... ok"), None);
    }

    #[test]
    fn the_host_bound_is_the_guest_backstop_plus_the_grace() {
        let default = Duration::from_secs(test_times::DEFAULT_BUDGET_SECONDS + HOST_GRACE_SECONDS);
        assert_eq!(bound_for(&Stage::Build), None);
        assert_eq!(bound_for(&Stage::Boot), Some(default));
        assert_eq!(bound_for(&Stage::Exit), Some(default));
        // A test's guest budget counts ticks and a loaded host stretches it, so the host waits for
        // the guest's wall-clock backstop, or it would kill a test the guest still lets run.
        assert_eq!(
            bound_for(&Stage::Test(
                "kernel::memory::tests::frames_are_zeroed".into()
            )),
            Some(Duration::from_secs(
                test_times::DEFAULT_BUDGET_SECONDS * test_times::BACKSTOP_FACTOR
                    + HOST_GRACE_SECONDS
            ))
        );
        // A declared slow test's longer budget reaches the host too.
        for &(needle, seconds) in test_times::SLOW_TESTS {
            assert_eq!(
                bound_for(&Stage::Test(format!("system_tests::user::x::{needle}"))),
                Some(Duration::from_secs(
                    seconds * test_times::BACKSTOP_FACTOR + HOST_GRACE_SECONDS
                ))
            );
        }
    }

    /// **The watchdog fires, names the test, and leaves nothing running.** A shell stands in for
    /// cargo, a `sleep` it starts stands in for QEMU, and the bound is one second instead of 420.
    /// The `sleep` must be gone afterwards: killing only the child is the orphaned-QEMU failure,
    /// and an orphan that still holds the pipe would also hang `finish`, so the check comes first.
    #[test]
    fn a_test_past_its_bound_is_killed_with_its_whole_tree() {
        fn one_second(stage: &Stage) -> Option<Duration> {
            matches!(stage, Stage::Test(_)).then_some(Duration::from_secs(1))
        }
        let pid_file = std::env::temp_dir().join(format!("xtask-watchdog-{}", std::process::id()));
        let started = Instant::now();
        let (mut child, watch) = Watch::spawn_bounded(
            Command::new("sh")
                .args([
                    "-c",
                    "sleep 300 & echo $! > \"$PID_FILE\"; echo 'running 1 tests'; \
                     printf 'test kernel::x::hangs ... '; wait",
                ])
                .env("PID_FILE", &pid_file),
            one_second,
        )
        .expect("sh runs");
        while watch.overrun().is_none() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let overrun = watch
            .overrun()
            .expect("the hang overran its one-second bound");
        assert_eq!(overrun.stage, Stage::Test("kernel::x::hangs".into()));
        let line = overrun.message("x86_64 system_tests");
        // How many seconds it "ran" depends on how promptly this thread polled, so only the
        // parts that do not are checked.
        assert!(
            line.contains("x86_64 system_tests: test kernel::x::hangs ran ")
                && line.contains("past its 1 s bound"),
            "{line}"
        );
        assert_eq!(watch.wait(&mut child, "x86_64 system_tests"), None);

        let grandchild = std::fs::read_to_string(&pid_file).expect("the shell wrote its pid");
        let _ = std::fs::remove_file(&pid_file);
        let grandchild = grandchild.trim();
        let alive = Command::new("kill")
            .args(["-0", grandchild])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if alive {
            let _ = Command::new("kill").args(["-KILL", grandchild]).status();
        }
        assert!(
            !alive,
            "pid {grandchild} (the stand-in for QEMU) outlived the watchdog"
        );
        let _ = watch.finish();
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    /// **A test announced again gets a fresh bound** (`--repeat`). Four runs of one test, each
    /// 0.6 s against a one-second bound and 2.4 s together, must not read as one hang. The clock is
    /// injected, so a stalled runner cannot fail it. The lines arrive as the reader sees them: the
    /// announcement before the test runs, then the whole line with its result.
    #[test]
    fn a_repeated_test_is_bounded_per_run_not_in_sum() {
        fn one_second(stage: &Stage) -> Option<Duration> {
            matches!(stage, Stage::Test(_)).then_some(Duration::from_secs(1))
        }
        let start = Instant::now();
        let at = |milliseconds: u64| start + Duration::from_millis(milliseconds);
        let mut p = Progress {
            stage: Stage::Build,
            since: start,
        };
        p.advance("running 1 tests", at(0));
        for run in 0..4 {
            let began = run * 600;
            p.advance("test kernel::x::repeats ... ", at(began));
            assert!(
                p.overrun(one_second, at(began + 590)).is_none(),
                "run {run} was bounded with the runs before it"
            );
            p.advance("test kernel::x::repeats ... ok", at(began + 600));
        }
        // A bound kept across runs would have fired by the second run above, at 1.19 s. One run
        // held past its own bound still fires.
        p.advance("test kernel::x::repeats ... ", at(2_400));
        let overrun = p
            .overrun(one_second, at(3_500))
            .expect("one run past its bound overran");
        assert_eq!(overrun.stage, Stage::Test("kernel::x::repeats".into()));
        assert_eq!(overrun.ran, Duration::from_millis(1_100));
    }

    /// Exit criterion 3's host test: the cross-check fails when the two clocks disagree, in both
    /// directions, and holds when they agree.
    #[test]
    fn the_clock_check_fails_when_the_guest_and_host_disagree() {
        // Honest: the bodies are most of the span.
        assert!(ClockCheck::judge(120_000, 129_000).is_ok());
        // A short image's fixed costs are inside the absolute slack.
        assert!(ClockCheck::judge(1_000, 6_400).is_ok());
        // A TSC calibrated 4x fast or slow, milestone 571's failure.
        assert!(
            ClockCheck::judge(4 * 60_000, 60_000)
                .unwrap_err()
                .contains("fast")
        );
        assert!(
            ClockCheck::judge(60_000 / 4, 60_000)
                .unwrap_err()
                .contains("slow")
        );
        // A clock that never calibrated reads zero for every test.
        assert!(ClockCheck::judge(0, 60_000).is_err());
    }

    #[test]
    fn the_record_file_round_trips_and_summarizes() {
        let rows = vec![
            Row {
                leg: "riscv64".into(),
                image: "system_tests".into(),
                kind: "phase".into(),
                name: "suite".into(),
                milliseconds: 129_000,
            },
            Row {
                leg: "riscv64".into(),
                image: "system_tests".into(),
                kind: "test".into(),
                name: "system_tests::display_tests::a_bitmap_font".into(),
                milliseconds: 9_900,
            },
        ];
        let mut text = String::from(HEADER);
        text.push('\n');
        for r in &rows {
            text.push_str(&r.tsv());
            text.push('\n');
        }
        assert_eq!(parse_file(&text), Ok(rows.clone()));
        assert!(parse_file("not a header\n").is_err());
        let md = markdown(&rows);
        assert!(md.contains("| riscv64 | system_tests | 1 |"));
        assert!(md.contains("`system_tests::display_tests`"));
        assert!(md.contains("| 9.9 |"));
        assert!(!md.contains("Slowest items"));
    }

    /// A job whose record holds only a gate's own items (milestone 808) gets their table and none
    /// of the kernel suite's, which would otherwise print as empty headings.
    #[test]
    fn a_record_of_items_alone_lists_the_items() {
        let rows = vec![Row {
            leg: "aarch64".into(),
            image: "first boot".into(),
            kind: "line".into(),
            name: "ls /".into(),
            milliseconds: 1_250,
        }];
        let md = markdown(&rows);
        assert!(
            md.contains("| 1.2 | line | aarch64 | first boot | `ls /` |"),
            "{md}"
        );
        assert!(!md.contains("Slowest tests"), "{md}");
        assert!(!md.contains("| leg | image | tests |"), "{md}");
    }
}
