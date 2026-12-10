//! The region table, and the claim that makes reclamation single-winner. The crate root's
//! arithmetic is what one caller decides; this module is what happens when two callers hold a name
//! for one region, which the loom harnesses model and Kani does not.
//! [`RegionTable::claim_for_destroy`] decides and removes in one `&mut self` call, so two callers
//! cannot both pass the check, and the [`DestroyClaim`] it mints is the only right to reclaim the
//! run. Everything is in page units, `base_page` included; the kernel multiplies.
//!
//! Name: provisional, for `RegionTable`, `DestroyClaim`, `insert_root`, `claim_for_destroy` and
//! `return_to_parent`. Nouns, as the tree's naming rule asks; `RegionTable` takes its shape from the crate's name, `memory_regions`.

mod ceilings;
mod claim;
mod object_kind;
mod page_use;
mod region;
mod region_table;

#[cfg(all(test, loom))]
mod interleavings;
#[cfg(all(test, not(loom)))]
mod tests;
#[cfg(kani)]
mod verification;

#[cfg(kani)]
use ceilings::COUNTED_KINDS;
pub use ceilings::{CeilingReached, Ceilings, Counted};
pub use claim::{DescendantRemoval, DestroyClaim};
pub use object_kind::ObjectKind;
pub use page_use::PageUse;
use region::Spent;
pub use region::{NO_PARENT, Region, RegionKey};
pub use region_table::RegionTable;
#[cfg(kani)]
pub(crate) use verification::RegionSnapshot;
