//! **What `root_supervisor`'s parent hands it: the tree's plan and the checked bytes of every
//! program in it** (milestone 811 (the boot services leave the kernel), fork 4, ruled 2026-11-28
//! UTC). The parent writes one page, the plan, and the images after it as blobs; `root_supervisor`
//! never sees the archive, so the tree builds only bytes its parent measured.
//!
//! The plan names `spawner` and `sub_server_supervisor`'s images and up to
//! [`SUPERVISED_MAXIMUM`] supervised programs. Each supervised program gets its own `spawner`
//! (§148 (a supervisor restarts by asking): a spawner builds only the one image it holds), and
//! `sub_server_supervisor` reads its child list from the same page. The parent and the tree share
//! this code, so the layout cannot drift between the two sides (§311 (a contract is code, not
//! prose)).
//!
//! Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.

use moho_abi::layout::{PAGE_BYTES, RUNTIME_WINDOWS};
pub use startup_page_contract::WindowKind;

/// Where the plan page sits in `root_supervisor` and in `sub_server_supervisor`. Each has its own
/// address space, and neither has another window here.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const PLAN_VIRTUAL_ADDRESS: u64 = RUNTIME_WINDOWS
    .page(memory_address_kinds::VirtualCpuAddress::new(0x3000_0000))
    .start()
    .get();

/// Where `root_supervisor`'s images start: `spawner`'s, then `sub_server_supervisor`'s, then each
/// supervised program's, each on its own page boundary ([`TreePlan::image_offsets`]).
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const IMAGES_VIRTUAL_ADDRESS: u64 = RUNTIME_WINDOWS
    .page(memory_address_kinds::VirtualCpuAddress::new(0x3010_0000))
    .start()
    .get();

/// The most bytes the images may span, so the last one ends inside the runtime band.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const IMAGES_SPAN_MAXIMUM: u64 =
    moho_abi::layout::RUNTIME_WINDOWS.end().get() - IMAGES_VIRTUAL_ADDRESS;

/// The most programs one tree supervises: the Non-Volatile Memory Express (NVMe) arm's four and
/// the clock service. Each costs
/// `root_supervisor` three capabilities while it builds, and `sub_server_supervisor` two for its
/// life.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const SUPERVISED_MAXIMUM: usize = 5;

/// **`root_supervisor`'s stack, in pages**: twice the default `CHILD_STACK_PAGES`, since it holds a
/// decoded [`TreePlan`] (about 2 KiB at [`SUPERVISED_MAXIMUM`] programs) and an unoptimized build
/// copies it more than once; four pages overflowed on riscv64 at five programs.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-progenitor-clock.
pub const ROOT_SUPERVISOR_STACK_PAGES: u64 = 8;

/// The most capabilities the parent may hand the tree for one program (fork 5, ruled 2026-11-29
/// UTC): a device's transport, interrupt and direct memory access run, or a server's endpoints and
/// channel pages. `root_supervisor` passes them to that program's spawner and keeps none.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
pub const PASSED_MAXIMUM: usize = 6;

/// The most capabilities one instance is born holding, in its slots 0, 1, 2, ...
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
pub const GRANTS_MAXIMUM: usize = 6;

/// The most windows a spawner maps into one instance from the capabilities it was passed.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
pub const MAPS_MAXIMUM: usize = 4;

/// Where a spawner holds the capabilities passed for its program: the first at this slot, the
/// rest after it, past its five fixed slots (request, reply, budget, report, child fault).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
pub const SUB_SERVER_PASSED_SLOT: u64 = 5;

/// Where a spawner whose program has a [`Reset`] holds its own address space with `WRITE`, past the
/// most capabilities that can be passed. No other spawner holds it.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
pub const OWN_ADDRESS_SPACE_SLOT: u64 = SUB_SERVER_PASSED_SLOT + PASSED_MAXIMUM as u64;

/// Words one supervised program takes in the plan: five sizes, two argument triples, the passed
/// rights with their count, the grants with theirs, the maps with theirs, and the reset.
const SUPERVISED_WORDS: usize =
    5 + 6 + 1 + PASSED_MAXIMUM + 1 + GRANTS_MAXIMUM + 1 + 2 * MAPS_MAXIMUM + 1;

/// Where a program's grants start among its words, after their count.
const GRANTS_AT: usize = 12 + PASSED_MAXIMUM + 1;

/// Where its maps start, after their count.
const MAPS_AT: usize = GRANTS_AT + GRANTS_MAXIMUM + 1;

/// Where its reset is, its last word.
const RESET_AT: usize = MAPS_AT + 2 * MAPS_MAXIMUM;

/// The bit of the reset word that says there is one; the four bytes below it name the capabilities.
const RESET_PRESENT: u64 = 1 << 32;

/// The plan's length in 64-bit words: a count, the two tree images' lengths, and
/// [`SUPERVISED_MAXIMUM`] programs.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const PLAN_WORDS: usize = 3 + SUPERVISED_WORDS * SUPERVISED_MAXIMUM;

/// The plan's length in bytes, which is less than a page.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const PLAN_BYTES: usize = PLAN_WORDS * 8;

/// **Where one of an instance's capabilities comes from.**
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    /// Nothing: an unused entry.
    #[default]
    Nothing,
    /// The `n`th capability the parent passed for this program, which the spawner holds at
    /// [`SUB_SERVER_PASSED_SLOT`] `+ n`.
    Passed(u8),
    /// The tree's report endpoint, which reaches the parent.
    Report,
    /// The region the instance is built in, so a reap returns its heap with the rest of it.
    OwnRegion,
    /// A notification the spawner makes in the instance's region and binds to the instance's
    /// thread before it starts, so the instance can wait on its endpoint and on a deadline at once:
    /// a timer it arms on this notification ends its `RECEIVE` (`moho_abi::notification`). A
    /// thread holds no capability to itself and so cannot bind one of its own, and the spawner
    /// keeps none of it (option A of `nifeos/record:notes/timer.md`, a provisional maintainer
    /// ruling of 2026-12-09 UTC). Every build makes a fresh one, and a program has at most one.
    ///
    /// Name: provisional, minted 2026-12-09 (UTC) by lane/ext4-commit-wakeup-notification.
    BoundNotification,
}

/// **One capability an instance is born holding**: where it comes from, and the rights it is
/// narrowed to.
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grant {
    /// Where the spawner takes it from.
    pub source: Source,
    /// The rights the instance gets, a `moho_abi::rights` set that fits 16 bits.
    pub rights: u64,
    /// The badge the instance's copy carries, or zero for the capability as passed: how one
    /// endpoint serves several clients each on its own window. It fits 32 bits, and only a
    /// [`Source::Passed`] endpoint is badged.
    pub badge: u64,
}

/// **One window a spawner maps into each instance**: one of the program's passed page frames, so
/// the instance uses the memory without holding a name it could hand on (fork 5).
///
/// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Map {
    /// Where in the instance the window starts.
    pub virtual_address: u64,
    /// Which passed capability it maps, as [`Source::Passed`] counts.
    pub passed: u8,
    /// A `moho_abi::address_space` `MAP_*` mode.
    pub mode: u8,
    /// What the instance's startup page calls the window, or `WindowKind(0)` for a window it is
    /// not told of. It fits 16 bits.
    pub kind: WindowKind,
    /// How many pages the startup page says the window spans: nonzero exactly when `kind` is.
    pub pages: u32,
}

/// **Which passed capabilities a spawner resets the device through before every build**, for a
/// program that drives a device granted direct (its registers mapped, no kernel mediation). Each
/// names a capability as [`Source::Passed`] counts, and all four are distinct.
///
/// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reset {
    /// The device's interrupt.
    pub interrupt: u8,
    /// The `DeviceFrame` run over the register window. A map names it too, and that map's `pages`
    /// is the run's length.
    pub registers: u8,
    /// The direct memory access run, whose first page holds the rings.
    pub direct_memory_access: u8,
    /// The device handoff record.
    pub record: u8,
}

impl Reset {
    fn all(self) -> [u8; 4] {
        [
            self.interrupt,
            self.registers,
            self.direct_memory_access,
            self.record,
        ]
    }
}

/// **One supervised program.**
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Supervised {
    /// The label its spawner stamps on its supervision capability, which the kernel hands back
    /// with each death (§148 as amended 2026-10-04). Nonzero, and unique in the plan.
    pub label: u64,
    /// Its image's length in bytes.
    pub image_size_bytes: u64,
    /// Pages in each instance's region: its segments, stack, tables, thread, its heap when it
    /// holds [`Source::OwnRegion`], and one page for its [`Source::BoundNotification`].
    pub instance_pages: u64,
    /// Pages its spawner's budget holds. The spawner splits all but `instance_pages` off first for
    /// its own scratch tables, and a reap returns an instance's region, so this bounds the
    /// instances alive at once (one), not the restarts.
    pub budget_pages: u64,
    /// Stack pages each instance gets, at least one.
    pub stack_pages: u64,
    /// The arguments its first instance starts with.
    pub first_arguments: [u64; 3],
    /// The arguments every rebuilt instance starts with, so a fault armed for the first instance
    /// is not armed again.
    pub restart_arguments: [u64; 3],
    /// How many capabilities the parent passes for it, at most [`PASSED_MAXIMUM`].
    pub passed: u64,
    /// The rights each passed capability is passed with, which `root_supervisor` hands its
    /// spawner exactly, since a delegation that asks for more than its source holds is refused.
    /// Each needs `GRANT`, which every hand onward takes.
    pub passed_rights: [u64; PASSED_MAXIMUM],
    /// What each instance is born holding, in its slots 0, 1, 2, ...; the first `grant_count`
    /// entries count.
    pub grants: [Grant; GRANTS_MAXIMUM],
    /// How many of `grants` are used.
    pub grant_count: u64,
    /// What each instance has mapped; the first `map_count` entries count.
    pub maps: [Map; MAPS_MAXIMUM],
    /// How many of `maps` are used.
    pub map_count: u64,
    /// How its spawner resets the device before every build, or `None` for a program whose device
    /// the kernel mediates or that drives none. A spawner with one also holds its own address
    /// space ([`OWN_ADDRESS_SPACE_SLOT`]).
    pub reset: Option<Reset>,
}

impl Supervised {
    /// The grants in use.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn grants(&self) -> &[Grant] {
        &self.grants[..(self.grant_count as usize).min(GRANTS_MAXIMUM)]
    }

    /// The maps in use.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn maps(&self) -> &[Map] {
        &self.maps[..(self.map_count as usize).min(MAPS_MAXIMUM)]
    }

    /// **Whether each instance is lent the region it is built in** (a [`Source::OwnRegion`]
    /// grant), which is the only thing that lets this program's spawner lend memory: its budget
    /// carries `GRANT` exactly when this is true, and every other spawner's is spend-only (fork 6
    /// of milestone 811 (the boot services leave the kernel), ruled 2026-11-29 UTC).
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn lends_its_region(&self) -> bool {
        self.grants().iter().any(|g| g.source == Source::OwnRegion)
    }

    /// How many pages the register run the reset names spans, from the map of it; `None` when no
    /// map names it.
    ///
    /// Name: provisional, minted 2026-12-04 (UTC) by lane/file-service-disk-direct.
    #[must_use]
    pub fn reset_register_pages(&self) -> Option<u32> {
        let reset = self.reset?;
        self.maps()
            .iter()
            .find(|m| m.passed == reset.registers && m.pages != 0)
            .map(|m| m.pages)
    }

    /// Whether every reset capability was passed, no two are the same, and a listed map says how
    /// long the register run is.
    fn reset_is_well_formed(&self) -> bool {
        let Some(reset) = self.reset else {
            return true;
        };
        let all = reset.all();
        all.iter().all(|&n| u64::from(n) < self.passed)
            && all.iter().enumerate().all(|(i, n)| !all[..i].contains(n))
            && self.reset_register_pages().is_some()
    }

    /// Whether every count fits, every grant and map names a capability that was passed, and at
    /// most one grant is a bound notification, since a thread takes one binding.
    fn is_well_formed(&self) -> bool {
        let passed = |n: u8| u64::from(n) < self.passed;
        let within = |n: u8, rights: u64| rights & !self.passed_rights[usize::from(n)] == 0;
        self.passed <= PASSED_MAXIMUM as u64
            && self.grant_count <= GRANTS_MAXIMUM as u64
            && self.map_count <= MAPS_MAXIMUM as u64
            && self.stack_pages >= 1
            && self.grants().iter().all(|g| {
                g.rights <= 0xffff
                    && g.badge <= u64::from(u32::MAX)
                    && match g.source {
                        Source::Nothing => false,
                        Source::Passed(n) => passed(n) && within(n, g.rights),
                        Source::Report | Source::OwnRegion | Source::BoundNotification => {
                            g.badge == 0
                        }
                    }
            })
            && self
                .grants()
                .iter()
                .filter(|g| g.source == Source::BoundNotification)
                .count()
                <= 1
            && self.maps().iter().all(|m| {
                passed(m.passed)
                    && m.mode <= 2
                    && m.kind.0 <= 0xffff
                    && (m.kind.0 == 0) == (m.pages == 0)
            })
            && self.reset_is_well_formed()
    }

    fn encode(&self, out: &mut [u64]) {
        const { assert!(RESET_AT + 1 == SUPERVISED_WORDS) };
        out[..5].copy_from_slice(&[
            self.label,
            self.image_size_bytes,
            self.instance_pages,
            self.budget_pages,
            self.stack_pages,
        ]);
        out[5..8].copy_from_slice(&self.first_arguments);
        out[8..11].copy_from_slice(&self.restart_arguments);
        out[11] = self.passed;
        out[12..GRANTS_AT - 1].copy_from_slice(&self.passed_rights);
        out[GRANTS_AT - 1] = self.grant_count;
        for (word, g) in out[GRANTS_AT..].iter_mut().zip(self.grants) {
            let (kind, n) = match g.source {
                Source::Nothing => (0, 0),
                Source::Passed(n) => (1, n),
                Source::Report => (2, 0),
                Source::OwnRegion => (3, 0),
                Source::BoundNotification => (4, 0),
            };
            *word = kind | u64::from(n) << 8 | g.rights << 16 | g.badge << 32;
        }
        out[MAPS_AT - 1] = self.map_count;
        for (pair, m) in out[MAPS_AT..]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(self.maps)
        {
            pair[0] = m.virtual_address;
            pair[1] = u64::from(m.passed)
                | u64::from(m.mode) << 8
                | u64::from(m.kind.0) << 16
                | u64::from(m.pages) << 32;
        }
        out[RESET_AT] = self.reset.map_or(0, |r| {
            RESET_PRESENT | u64::from(u32::from_le_bytes(r.all()))
        });
    }

    fn decode(words: &[u64]) -> Option<Self> {
        let mut s = Self {
            label: words[0],
            image_size_bytes: words[1],
            instance_pages: words[2],
            budget_pages: words[3],
            stack_pages: words[4],
            first_arguments: [words[5], words[6], words[7]],
            restart_arguments: [words[8], words[9], words[10]],
            passed: words[11],
            grant_count: words[GRANTS_AT - 1],
            map_count: words[MAPS_AT - 1],
            ..Self::default()
        };
        s.passed_rights.copy_from_slice(&words[12..GRANTS_AT - 1]);
        for (g, &word) in s.grants.iter_mut().zip(&words[GRANTS_AT..]) {
            let n = (word >> 8) as u8;
            let source = match word & 0xff {
                0 => Source::Nothing,
                1 => Source::Passed(n),
                2 => Source::Report,
                3 => Source::OwnRegion,
                4 => Source::BoundNotification,
                _ => return None,
            };
            *g = Grant {
                source,
                rights: (word >> 16) & 0xffff,
                badge: word >> 32,
            };
        }
        for (m, pair) in s.maps.iter_mut().zip(words[MAPS_AT..].as_chunks::<2>().0) {
            *m = Map {
                virtual_address: pair[0],
                passed: pair[1] as u8,
                mode: (pair[1] >> 8) as u8,
                kind: WindowKind((pair[1] >> 16) as u16 as u32),
                pages: (pair[1] >> 32) as u32,
            };
        }
        s.reset = match words[RESET_AT] {
            0 => None,
            word if word & !0xffff_ffff == RESET_PRESENT => {
                let [interrupt, registers, direct_memory_access, record] =
                    (word as u32).to_le_bytes();
                Some(Reset {
                    interrupt,
                    registers,
                    direct_memory_access,
                    record,
                })
            }
            _ => return None,
        };
        Some(s)
    }
}

/// **The plan.** Build one with [`TreePlan::new`] and [`TreePlan::supervise`], write it with
/// [`TreePlan::encode`], read it back with [`TreePlan::decode`].
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
///
/// # Examples
///
/// ```
/// use supervision_contract::tree_plan::{Grant, PLAN_BYTES, Source, Supervised, TreePlan};
///
/// let mut plan = TreePlan::new(9000, 5000);
/// let mut program = Supervised {
///     label: 0x1abe_0a01,
///     image_size_bytes: 300,
///     instance_pages: 48,
///     budget_pages: 384,
///     stack_pages: 4,
///     restart_arguments: [0, 1, 0],
///     passed: 1,
///     grant_count: 2,
///     ..Supervised::default()
/// };
/// program.passed_rights[0] = 0b101;
/// program.grants[0] = Grant { source: Source::Report, rights: 0b10, badge: 0 };
/// // An endpoint whose instance copy carries badge 7, so its server knows which client it is.
/// program.grants[1] = Grant { source: Source::Passed(0), rights: 0b01, badge: 7 };
/// assert!(plan.supervise(program));
/// let mut page = [0u8; PLAN_BYTES];
/// plan.encode(&mut page);
/// assert_eq!(TreePlan::decode(&page), Some(plan));
///
/// // Each image starts on a page: spawner's at 0, then each after the pages the one before fills.
/// assert_eq!(&plan.image_offsets()[..3], &[0, 12288, 20480]);
///
/// // A second program under the same label is refused, since a death could not say whose it was.
/// let again = plan.supervised()[0];
/// assert!(!plan.supervise(again));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreePlan {
    /// `spawner`'s image length in bytes.
    pub spawn_server_size_bytes: u64,
    /// `sub_server_supervisor`'s image length in bytes.
    pub sub_server_supervisor_size_bytes: u64,
    supervised: [Supervised; SUPERVISED_MAXIMUM],
    count: usize,
}

impl TreePlan {
    /// A plan that supervises nothing yet.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub const fn new(spawn_server_size_bytes: u64, sub_server_supervisor_size_bytes: u64) -> Self {
        Self {
            spawn_server_size_bytes,
            sub_server_supervisor_size_bytes,
            supervised: [Supervised {
                label: 0,
                image_size_bytes: 0,
                instance_pages: 0,
                budget_pages: 0,
                stack_pages: 0,
                first_arguments: [0; 3],
                restart_arguments: [0; 3],
                passed: 0,
                passed_rights: [0; PASSED_MAXIMUM],
                grants: [Grant {
                    source: Source::Nothing,
                    rights: 0,
                    badge: 0,
                }; GRANTS_MAXIMUM],
                grant_count: 0,
                maps: [Map {
                    virtual_address: 0,
                    passed: 0,
                    mode: 0,
                    kind: WindowKind(0),
                    pages: 0,
                }; MAPS_MAXIMUM],
                map_count: 0,
                reset: None,
            }; SUPERVISED_MAXIMUM],
            count: 0,
        }
    }

    /// Add one program. `false`, and the plan unchanged, when it is full, when the label is zero
    /// or already taken, when a grant or map names a capability that was not passed, or when the
    /// images would no longer fit in [`IMAGES_SPAN_MAXIMUM`].
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    pub fn supervise(&mut self, program: Supervised) -> bool {
        if self.count == SUPERVISED_MAXIMUM
            || program.label == 0
            || !program.is_well_formed()
            || self.supervised().iter().any(|s| s.label == program.label)
        {
            return false;
        }
        self.supervised[self.count] = program;
        self.count += 1;
        if self.images_span() > IMAGES_SPAN_MAXIMUM {
            self.count -= 1;
            return false;
        }
        true
    }

    /// The supervised programs, in the order their spawners are built.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn supervised(&self) -> &[Supervised] {
        &self.supervised[..self.count]
    }

    /// Where `root_supervisor` holds the `n`th capability passed for supervised program `i`: after
    /// its budget and report endpoint (slots 0 and 1), in plan order.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn passed_slot(&self, i: usize, n: u64) -> u64 {
        2 + self.supervised()[..i].iter().map(|s| s.passed).sum::<u64>() + n
    }

    /// How many capabilities the parent passes for the whole tree.
    ///
    /// Name: provisional, minted 2026-11-29 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn passed(&self) -> u64 {
        self.supervised().iter().map(|s| s.passed).sum()
    }

    /// Each image's offset from [`IMAGES_VIRTUAL_ADDRESS`]: `spawner`'s, `sub_server_supervisor`'s,
    /// then each supervised program's. Entries past the plan's programs are zero.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn image_offsets(&self) -> [u64; 2 + SUPERVISED_MAXIMUM] {
        let mut offsets = [0; 2 + SUPERVISED_MAXIMUM];
        let mut at = 0;
        for (i, len) in self.image_byte_counts().enumerate() {
            offsets[i] = at;
            at += len.div_ceil(PAGE_BYTES) * PAGE_BYTES;
        }
        offsets
    }

    /// The bytes from [`IMAGES_VIRTUAL_ADDRESS`] to the end of the last image's last page.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn images_span(&self) -> u64 {
        self.image_byte_counts()
            .map(|len| len.div_ceil(PAGE_BYTES) * PAGE_BYTES)
            .sum()
    }

    fn image_byte_counts(&self) -> impl Iterator<Item = u64> + '_ {
        [
            self.spawn_server_size_bytes,
            self.sub_server_supervisor_size_bytes,
        ]
        .into_iter()
        .chain(self.supervised().iter().map(|s| s.image_size_bytes))
    }

    /// Write the plan as [`PLAN_WORDS`] little-endian words.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    pub fn encode(&self, out: &mut [u8; PLAN_BYTES]) {
        let mut words = [0u64; PLAN_WORDS];
        words[0] = self.count as u64;
        words[1] = self.spawn_server_size_bytes;
        words[2] = self.sub_server_supervisor_size_bytes;
        for (s, chunk) in self
            .supervised()
            .iter()
            .zip(words[3..].as_chunks_mut::<SUPERVISED_WORDS>().0)
        {
            s.encode(chunk);
        }
        for (chunk, word) in out.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            *chunk = word.to_le_bytes();
        }
    }

    /// Read a plan [`encode`](TreePlan::encode) wrote. `None` for one it could not have written:
    /// too short, too many programs, a zero or repeated label, a grant of something not passed, or
    /// images past the span.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes = bytes.get(..PLAN_BYTES)?;
        let mut words = [0u64; PLAN_WORDS];
        for (word, chunk) in words.iter_mut().zip(bytes.as_chunks::<8>().0) {
            *word = u64::from_le_bytes(*chunk);
        }
        let count = usize::try_from(words[0]).ok()?;
        if count > SUPERVISED_MAXIMUM {
            return None;
        }
        let mut plan = Self::new(words[1], words[2]);
        for chunk in words[3..]
            .as_chunks::<SUPERVISED_WORDS>()
            .0
            .iter()
            .take(count)
        {
            if !plan.supervise(Supervised::decode(chunk)?) {
                return None;
            }
        }
        (plan.images_span() <= IMAGES_SPAN_MAXIMUM).then_some(plan)
    }
}

/// `sub_server_supervisor`'s slot for the request endpoint to the spawner of supervised program
/// `i`, after its fault endpoint (slot 0) and its report endpoint (slot 1).
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
#[must_use]
pub const fn supervisor_request_slot(i: usize) -> u64 {
    2 + 2 * i as u64
}

/// `sub_server_supervisor`'s slot for the reply endpoint from the spawner of supervised program
/// `i`, beside its request endpoint.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
#[must_use]
pub const fn supervisor_reply_slot(i: usize) -> u64 {
    supervisor_request_slot(i) + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program that uses every field, each with its own value, so a field the page drops,
    /// misplaces or shifts reads back wrong.
    fn every_field(label: u64) -> Supervised {
        let mut program = Supervised {
            label,
            image_size_bytes: 3 * PAGE_BYTES + 5,
            instance_pages: 48 + label,
            budget_pages: 384 + label,
            stack_pages: 4 + label,
            first_arguments: [(label << 32) | 1, 2, 3],
            restart_arguments: [4, 5, (label << 32) | 6],
            passed: PASSED_MAXIMUM as u64,
            grant_count: GRANTS_MAXIMUM as u64,
            map_count: MAPS_MAXIMUM as u64,
            reset: Some(Reset {
                interrupt: 0,
                registers: 3,
                direct_memory_access: 4,
                record: 1,
            }),
            ..Supervised::default()
        };
        for (n, rights) in program.passed_rights.iter_mut().enumerate() {
            *rights = 0xff00 | n as u64;
        }
        program.grants = [
            Grant {
                source: Source::Report,
                rights: 0xfffe,
                badge: 0,
            },
            Grant {
                source: Source::OwnRegion,
                rights: 0x8001,
                badge: 0,
            },
            Grant {
                source: Source::Passed(5),
                rights: 0xff05,
                badge: 0xffff_ffff,
            },
            Grant {
                source: Source::Passed(1),
                rights: 0x0100,
                badge: label,
            },
            Grant {
                source: Source::BoundNotification,
                rights: 0x4004,
                badge: 0,
            },
            Grant {
                source: Source::Passed(0),
                rights: 0,
                badge: 0x8000_0000,
            },
        ];
        for (i, map) in program.maps.iter_mut().enumerate() {
            let listed = i != 1;
            *map = Map {
                virtual_address: ((0x4000 + label) << 20) | ((i as u64) << 12),
                passed: 5 - i as u8,
                mode: i as u8 % 3,
                kind: WindowKind(if listed { 0xfff0 | i as u32 } else { 0 }),
                pages: if listed { u32::MAX - i as u32 } else { 0 },
            };
        }
        program
    }

    /// A full plan, every field of every program in use, reads back exactly, and its last word is
    /// the page's last: `PLAN_BYTES` carries no slack a reader would have to skip.
    #[test]
    fn a_full_plan_reads_back_exactly() {
        let mut plan = TreePlan::new(9000, 5000);
        for label in 1..=SUPERVISED_MAXIMUM as u64 {
            assert!(plan.supervise(every_field(label)), "program {label} fits");
        }
        assert!(!plan.supervise(every_field(9)), "one more does not");
        let mut page = [0u8; PLAN_BYTES];
        plan.encode(&mut page);
        assert_eq!(TreePlan::decode(&page), Some(plan));
        assert_ne!(page[PLAN_BYTES - 8..], [0; 8]);
    }

    /// Each malformed entry is refused on its own: a count past its array, no stack, a grant of
    /// nothing, with rights past 16 bits, with a badge past 32 bits or on something not passed, a
    /// map of a capability never passed or in no mode, or whose window kind and page count
    /// disagree about whether it is listed or has a kind past 16 bits, a second bound notification
    /// or a badged one, or a reset that names a capability twice, one never passed, or a register
    /// run no listed map spans.
    #[test]
    fn each_malformed_entry_is_refused() {
        let good = every_field(1);
        let breaks: [fn(&mut Supervised); 26] = [
            |p| p.grants[0].source = Source::BoundNotification,
            |p| p.grants[4].badge = 1,
            |p| p.passed += 1,
            |p| p.grant_count += 1,
            |p| p.map_count += 1,
            |p| p.stack_pages = 0,
            |p| p.grants[0].source = Source::Nothing,
            |p| p.grants[0].rights = 0x1_0000,
            |p| p.maps[3].mode = 3,
            |p| p.grants[2].badge = 0x1_0000_0000,
            |p| p.grants[0].badge = 1,
            |p| p.grants[1].badge = 1,
            |p| p.maps[0].pages = 0,
            |p| p.maps[1].pages = 1,
            |p| p.maps[1].kind = WindowKind(1),
            |p| p.maps[2].kind = WindowKind(0x1_0000),
            // Only grant 2 and map 0 name capability 5, so each of these refuses on one entry.
            |p| {
                p.passed = 5;
                p.map_count = 0;
                p.reset = None;
            },
            |p| {
                p.passed = 5;
                p.grant_count = 2;
                p.reset = None;
            },
            // The register run's map is unlisted, or no map names the run.
            |p| {
                p.reset = p.reset.map(|r| Reset {
                    registers: 4,
                    direct_memory_access: 3,
                    ..r
                });
            },
            |p| p.map_count = 2,
            // One capability named twice.
            |p| p.reset = p.reset.map(|r| Reset { record: 0, ..r }),
            |p| p.reset = p.reset.map(|r| Reset { interrupt: 3, ..r }),
            |p| {
                p.reset = p.reset.map(|r| Reset {
                    direct_memory_access: 1,
                    ..r
                });
            },
            // Each names one capability past those passed.
            |p| p.reset = p.reset.map(|r| Reset { interrupt: 6, ..r }),
            |p| {
                p.reset = p.reset.map(|r| Reset {
                    direct_memory_access: 6,
                    ..r
                });
            },
            |p| p.reset = p.reset.map(|r| Reset { record: 6, ..r }),
        ];
        for (i, break_it) in breaks.iter().enumerate() {
            let mut bad = good;
            break_it(&mut bad);
            assert!(!TreePlan::new(0, 0).supervise(bad), "break {i} is refused");
        }
        assert!(TreePlan::new(0, 0).supervise(good));
    }

    /// A reset word `encode` could not have written is refused: a bit above the presence bit, or
    /// capabilities named with the presence bit clear.
    #[test]
    fn a_reset_word_that_is_not_canonical_is_refused() {
        let mut plan = TreePlan::new(9000, 5000);
        assert!(plan.supervise(every_field(1)));
        let mut page = [0u8; PLAN_BYTES];
        plan.encode(&mut page);
        let at = (3 + RESET_AT) * 8;
        assert_eq!(page[at..at + 8], [0, 3, 4, 1, 1, 0, 0, 0]);
        let mut high = page;
        high[at + 5] = 1;
        assert_eq!(TreePlan::decode(&high), None);
        let mut absent = page;
        absent[at + 4] = 0;
        assert_eq!(TreePlan::decode(&absent), None);
        absent[at..at + 8].fill(0);
        assert_eq!(
            TreePlan::decode(&absent).map(|p| p.supervised()[0].reset),
            Some(None)
        );
    }

    /// Each grant's source is its word's low byte, the numbers `encode` writes, and a byte past
    /// the last source is refused rather than read as some other source.
    #[test]
    fn each_source_has_its_number_and_a_later_number_is_refused() {
        let mut plan = TreePlan::new(9000, 5000);
        assert!(plan.supervise(every_field(1)));
        let mut page = [0u8; PLAN_BYTES];
        plan.encode(&mut page);
        let grant = |i: usize| (3 + GRANTS_AT + i) * 8;
        let numbers: [u8; GRANTS_MAXIMUM] = core::array::from_fn(|i| page[grant(i)]);
        assert_eq!(numbers, [2, 3, 1, 1, 4, 1]);
        let mut past = page;
        past[grant(4)] = 5;
        assert_eq!(TreePlan::decode(&past), None);
    }

    /// The images may fill the span to its last byte and not one byte past it, on both sides.
    #[test]
    fn the_images_fill_the_span_exactly() {
        let fits = Supervised {
            label: 1,
            image_size_bytes: IMAGES_SPAN_MAXIMUM - 2 * PAGE_BYTES,
            stack_pages: 1,
            ..Supervised::default()
        };
        let mut plan = TreePlan::new(PAGE_BYTES, PAGE_BYTES);
        assert!(plan.supervise(fits));
        assert_eq!(
            IMAGES_VIRTUAL_ADDRESS + plan.images_span(),
            moho_abi::layout::RUNTIME_WINDOWS.end().get()
        );
        let mut page = [0u8; PLAN_BYTES];
        plan.encode(&mut page);
        assert_eq!(TreePlan::decode(&page), Some(plan));
        let past = Supervised {
            image_size_bytes: fits.image_size_bytes + 1,
            ..fits
        };
        assert!(!TreePlan::new(PAGE_BYTES, PAGE_BYTES).supervise(past));
    }

    /// `root_supervisor` holds what is passed for each program in one run of slots after its
    /// budget and report endpoint, in plan order, none shared.
    #[test]
    fn passed_capabilities_take_consecutive_slots_after_the_fixed_two() {
        let mut plan = TreePlan::new(PAGE_BYTES, PAGE_BYTES);
        for (label, passed) in [(1, 2), (2, 0), (3, 1), (4, 3)] {
            let program = Supervised {
                label,
                passed,
                ..every_field(label)
            };
            let program = Supervised {
                grant_count: 0,
                map_count: 0,
                reset: None,
                ..program
            };
            assert!(plan.supervise(program));
        }
        let slots: alloc_free::Slots = plan
            .supervised()
            .iter()
            .enumerate()
            .flat_map(|(i, s)| (0..s.passed).map(move |n| (i, n)))
            .map(|(i, n)| plan.passed_slot(i, n))
            .collect();
        assert_eq!(plan.passed(), 6);
        assert_eq!(slots.as_slice(), &[2, 3, 4, 5, 6, 7]);
    }

    /// A spawner's own address space sits in the first slot past the last one a passed capability
    /// can take.
    #[test]
    fn own_address_space_slot_is_the_first_past_every_passed_slot() {
        let last_passed = SUB_SERVER_PASSED_SLOT + PASSED_MAXIMUM as u64 - 1;
        assert_eq!(OWN_ADDRESS_SPACE_SLOT, last_passed + 1);
        assert_eq!(OWN_ADDRESS_SPACE_SLOT, 11);
    }

    /// `sub_server_supervisor` holds each spawner's request and reply endpoints in one run after
    /// its fault and report slots, none shared.
    #[test]
    fn supervisor_slots_are_consecutive_after_the_fixed_two() {
        let slots: alloc_free::Slots = (0..SUPERVISED_MAXIMUM)
            .flat_map(|i| [supervisor_request_slot(i), supervisor_reply_slot(i)])
            .collect();
        assert_eq!(slots.as_slice(), &[2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    }

    /// The crate is `no_std` with no allocator, so the tests collect slots into a fixed array.
    mod alloc_free {
        #[derive(Default)]
        pub(super) struct Slots([u64; 16], usize);
        impl Slots {
            pub(super) fn as_slice(&self) -> &[u64] {
                &self.0[..self.1]
            }
        }
        impl FromIterator<u64> for Slots {
            fn from_iter<I: IntoIterator<Item = u64>>(iter: I) -> Self {
                let mut slots = Self::default();
                for slot in iter {
                    slots.0[slots.1] = slot;
                    slots.1 += 1;
                }
                slots
            }
        }
    }

    /// A plan cannot lend an instance more than its parent passed: a grant of a capability never
    /// passed is refused, and so is one carrying rights the passed capability lacks.
    #[test]
    fn a_grant_beyond_what_was_passed_is_refused() {
        let mut plan = TreePlan::new(PAGE_BYTES, PAGE_BYTES);
        let mut never_passed = Supervised {
            label: 2,
            image_size_bytes: PAGE_BYTES,
            stack_pages: 1,
            passed: 1,
            grant_count: 1,
            ..Supervised::default()
        };
        never_passed.passed_rights = [0b01; PASSED_MAXIMUM];
        never_passed.grants[0] = Grant {
            source: Source::Passed(1),
            rights: 0b01,
            badge: 0,
        };
        assert!(!plan.supervise(never_passed));
        let mut wider = Supervised {
            label: 3,
            ..never_passed
        };
        wider.passed_rights = [0; PASSED_MAXIMUM];
        wider.passed_rights[0] = 0b01;
        wider.grants[0] = Grant {
            source: Source::Passed(0),
            rights: 0b11,
            badge: 0,
        };
        assert!(!plan.supervise(wider));
        assert!(plan.supervised().is_empty());
    }

    /// Only a plan entry that lends an instance its own region makes its spawner's budget
    /// grantable, and the page `root_supervisor` decodes says the same as the one the progenitor
    /// wrote: a program granted only passed capabilities and the report still gets a spend-only
    /// spawner, which cannot lend anything it carves.
    #[test]
    fn only_an_own_region_grant_lets_a_sub_server_lend() {
        let grant = |source| Grant {
            source,
            rights: 1,
            badge: 0,
        };
        let mut grants = [Grant::default(); GRANTS_MAXIMUM];
        grants[0] = grant(Source::Report);
        grants[1] = grant(Source::Passed(0));
        let spend_only = Supervised {
            label: 1,
            image_size_bytes: PAGE_BYTES,
            stack_pages: 1,
            passed: 1,
            passed_rights: [1; PASSED_MAXIMUM],
            grants,
            grant_count: 2,
            ..Supervised::default()
        };
        grants[2] = grant(Source::OwnRegion);
        let lender = Supervised {
            label: 2,
            grants,
            grant_count: 3,
            ..spend_only
        };
        let mut plan = TreePlan::new(PAGE_BYTES, PAGE_BYTES);
        assert!(plan.supervise(spend_only) && plan.supervise(lender));
        let mut page = [0u8; PLAN_BYTES];
        plan.encode(&mut page);
        let decoded = TreePlan::decode(&page).expect("the plan decodes");
        let [first, second] = decoded.supervised() else {
            panic!("two programs were supervised");
        };
        assert!(!first.lends_its_region());
        assert!(second.lends_its_region());
    }

    /// A plan whose images would run past the runtime band is refused on both sides: the parent
    /// cannot add the program, and a page claiming one does not decode. Without the check the
    /// tree's last blob would overlap the heap band.
    #[test]
    fn images_past_the_runtime_band_are_refused() {
        let mut plan = TreePlan::new(PAGE_BYTES, PAGE_BYTES);
        let huge = Supervised {
            label: 1,
            image_size_bytes: IMAGES_SPAN_MAXIMUM,
            stack_pages: 1,
            ..Supervised::default()
        };
        assert!(!plan.supervise(huge));
        assert!(plan.supervised().is_empty());

        let mut page = [0u8; PLAN_BYTES];
        plan.encode(&mut page);
        page[..8].copy_from_slice(&1u64.to_le_bytes());
        page[24..32].copy_from_slice(&1u64.to_le_bytes());
        page[32..40].copy_from_slice(&IMAGES_SPAN_MAXIMUM.to_le_bytes());
        page[56..64].copy_from_slice(&1u64.to_le_bytes());
        assert_eq!(TreePlan::decode(&page), None);
    }
}
