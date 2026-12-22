The exclusive right to reclaim one region. Minted only by
[`claim_for_destroy`], which removes the region's table slot in
the same borrow, so at most one can exist for a region. Not `Copy` and not `Clone`: duplicating
a claim would duplicate the right to free the run.

A claim dropped without being spent leaks the region's pages quietly: `#[must_use]` catches an
unused result and nothing else, and the crate cannot see a drop. The caller spends every claim
it mints, by [`return_to_parent`] for a child, which consumes
it, or by handing the run back to the allocator for a root. The crate does not panic on a
dropped claim, because a panic there would turn a caller's leak into a crash.

# The two doctests below are a gate

`#[derive(Clone)]` or a `pub` field would hand the kernel back a right to free pages the table
no longer knows it gave out. The repository's lint pins this module's public items. These pin field
visibility and the missing traits, each by its error code, since a bare `compile_fail` passes
on any failure, a typo included. Private fields: a caller cannot build its own claim. A claim
cannot be duplicated: two claims for one region is two callers in the free loop.

```compile_fail,E0451
let claim = memory_regions::DestroyClaim { base_page: 0, pages: 4, parent: memory_regions::NO_PARENT, is_root: true };
let _ = claim.pages();
```

```compile_fail,E0599
let mut table = memory_regions::RegionTable::<2>::new();
let name = table.insert_root(0x1000, 4).unwrap();
let claim = table.claim_for_destroy(name).unwrap();
let second = claim.clone();
let _ = (claim.pages(), second.pages());
```

```
let mut table = memory_regions::RegionTable::<2>::new();
let name = table.insert_root(0x1000, 4).unwrap();
let claim = table.claim_for_destroy(name).unwrap();
assert_eq!(claim.pages(), 4);
assert!(claim.is_root());
```

[`claim_for_destroy`]: RegionTable::claim_for_destroy
[`return_to_parent`]: RegionTable::return_to_parent
