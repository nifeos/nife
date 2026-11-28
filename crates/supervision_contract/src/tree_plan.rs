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

use address_space_layout::{PAGE_BYTES, runtime_window};

/// Where the plan page sits in `root_supervisor` and in `sub_server_supervisor`. Each has its own
/// address space, and neither has another window here.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const PLAN_VIRTUAL_ADDRESS: u64 = runtime_window(0x3000_0000);

/// Where `root_supervisor`'s images start: `spawner`'s, then `sub_server_supervisor`'s, then each
/// supervised program's, each on its own page boundary ([`TreePlan::image_offsets`]).
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const IMAGES_VIRTUAL_ADDRESS: u64 = runtime_window(0x3010_0000);

/// The most bytes the images may span, so the last one ends inside the runtime band.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const IMAGES_SPAN_MAXIMUM: u64 =
    address_space_layout::RUNTIME_WINDOWS.end - IMAGES_VIRTUAL_ADDRESS;

/// The most programs one tree supervises. Each costs `root_supervisor` three capabilities while it
/// builds, and `sub_server_supervisor` two for its life.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const SUPERVISED_MAXIMUM: usize = 4;

/// The plan's length in 64-bit words: a count, the two tree images' lengths, and five words for
/// each supervised program.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const PLAN_WORDS: usize = 3 + SUPERVISED_WORDS * SUPERVISED_MAXIMUM;

/// The plan's length in bytes, which is less than a page.
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
pub const PLAN_BYTES: usize = PLAN_WORDS * 8;

const SUPERVISED_WORDS: usize = 5;

/// **One supervised program.**
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Supervised {
    /// The label its spawner stamps on its supervision capability, which the kernel hands back
    /// with each death (§148 as amended 2026-10-04). Nonzero, and unique in the plan.
    pub label: u64,
    /// The attempt its first instance is started as, in its second argument register.
    pub first_attempt: u64,
    /// Its image's length in bytes.
    pub image_bytes: u64,
    /// Pages in each instance's region: its segments, stack, tables and thread.
    pub instance_pages: u64,
    /// Pages its spawner's budget holds. A reap returns an instance's region, so this bounds the
    /// instances alive at once, not the restarts.
    pub budget_pages: u64,
}

/// **The plan.** Build one with [`TreePlan::new`] and [`TreePlan::supervise`], write it with
/// [`TreePlan::encode`], read it back with [`TreePlan::decode`].
///
/// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
///
/// # Examples
///
/// ```
/// use supervision_contract::tree_plan::{PLAN_BYTES, Supervised, TreePlan};
///
/// let mut plan = TreePlan::new(9000, 5000);
/// assert!(plan.supervise(Supervised {
///     label: 0x1abe_0a01,
///     first_attempt: 0,
///     image_bytes: 300,
///     instance_pages: 48,
///     budget_pages: 384,
/// }));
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
    pub spawn_server_bytes: u64,
    /// `sub_server_supervisor`'s image length in bytes.
    pub sub_server_supervisor_bytes: u64,
    supervised: [Supervised; SUPERVISED_MAXIMUM],
    count: usize,
}

impl TreePlan {
    /// A plan that supervises nothing yet.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub const fn new(spawn_server_bytes: u64, sub_server_supervisor_bytes: u64) -> Self {
        Self {
            spawn_server_bytes,
            sub_server_supervisor_bytes,
            supervised: [Supervised {
                label: 0,
                first_attempt: 0,
                image_bytes: 0,
                instance_pages: 0,
                budget_pages: 0,
            }; SUPERVISED_MAXIMUM],
            count: 0,
        }
    }

    /// Add one program. `false`, and the plan unchanged, when it is full, when the label is zero
    /// or already taken, or when the images would no longer fit in [`IMAGES_SPAN_MAXIMUM`].
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    pub fn supervise(&mut self, program: Supervised) -> bool {
        if self.count == SUPERVISED_MAXIMUM
            || program.label == 0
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
        [self.spawn_server_bytes, self.sub_server_supervisor_bytes]
            .into_iter()
            .chain(self.supervised().iter().map(|s| s.image_bytes))
    }

    /// Write the plan as [`PLAN_WORDS`] little-endian words.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    pub fn encode(&self, out: &mut [u8; PLAN_BYTES]) {
        let mut words = [0u64; PLAN_WORDS];
        words[0] = self.count as u64;
        words[1] = self.spawn_server_bytes;
        words[2] = self.sub_server_supervisor_bytes;
        for (i, s) in self.supervised().iter().enumerate() {
            let at = 3 + i * SUPERVISED_WORDS;
            words[at..at + SUPERVISED_WORDS].copy_from_slice(&[
                s.label,
                s.first_attempt,
                s.image_bytes,
                s.instance_pages,
                s.budget_pages,
            ]);
        }
        for (chunk, word) in out.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            *chunk = word.to_le_bytes();
        }
    }

    /// Read a plan [`encode`](TreePlan::encode) wrote. `None` for one it could not have written:
    /// too short, too many programs, a zero or repeated label, or images past the span.
    ///
    /// Name: provisional, minted 2026-11-28 (UTC) by lane/811-supervision-on-boot.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes = bytes.get(..PLAN_BYTES)?;
        let word = |i: usize| {
            let mut w = [0u8; 8];
            w.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
            u64::from_le_bytes(w)
        };
        let count = usize::try_from(word(0)).ok()?;
        if count > SUPERVISED_MAXIMUM {
            return None;
        }
        let mut plan = Self::new(word(1), word(2));
        for i in 0..count {
            let at = 3 + i * SUPERVISED_WORDS;
            let program = Supervised {
                label: word(at),
                first_attempt: word(at + 1),
                image_bytes: word(at + 2),
                instance_pages: word(at + 3),
                budget_pages: word(at + 4),
            };
            if !plan.supervise(program) {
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

    /// A plan whose images would run past the runtime band is refused on both sides: the parent
    /// cannot add the program, and a page claiming one does not decode. Without the check the
    /// tree's last blob would overlap the heap band.
    #[test]
    fn images_past_the_runtime_band_are_refused() {
        let mut plan = TreePlan::new(PAGE_BYTES, PAGE_BYTES);
        let huge = Supervised {
            label: 1,
            image_bytes: IMAGES_SPAN_MAXIMUM,
            ..Supervised::default()
        };
        assert!(!plan.supervise(huge));
        assert!(plan.supervised().is_empty());

        let mut page = [0u8; PLAN_BYTES];
        plan.encode(&mut page);
        page[..8].copy_from_slice(&1u64.to_le_bytes());
        page[24..32].copy_from_slice(&1u64.to_le_bytes());
        page[40..48].copy_from_slice(&IMAGES_SPAN_MAXIMUM.to_le_bytes());
        assert_eq!(TreePlan::decode(&page), None);
    }
}
