**The first page mapped at or above `cursor`, reading at most `budget` entries**, the
descent included. A budget below [`PageFormat::LEVELS`] counts as `LEVELS`, so every call
that does not find a page moves past at least one.

Refuses a mapper of the high half and a `cursor` outside the low half or above
[`PageFormat::LOW_HALF_MAPPING_END`] ([`MapError::WrongHalf`]), and a misaligned one
([`MapError::Misaligned`]).

# Examples

```
# use std::cell::RefCell;
# use page_tables::{Aarch64, Flags, Half, Mapper, NextMapped, PageTable};
# let tables: RefCell<Vec<*mut PageTable>> = RefCell::new(Vec::new());
# let mut fresh = || {
#     let p = Box::into_raw(Box::new(PageTable::new()));
#     tables.borrow_mut().push(p);
#     p as u64
# };
# let root = fresh();
# let to_ptr = (|physical_address: u64| physical_address as *mut PageTable) as fn(u64) -> *mut PageTable;
# // SAFETY: a fresh, zeroed, aligned table; host addresses stand for physical ones.
# let mut m: Mapper<_, fn(u64) -> *mut PageTable, Aarch64> =
#     unsafe { Mapper::new(root, Half::Low, || Some(fresh()), to_ptr) };
m.map(0x40_0000, 0x4000_0000, Flags::user_code()).unwrap();
assert_eq!(
    m.next_mapped(0, 512),
    Ok(NextMapped::Page { virtual_address: 0x40_0000, flags: Flags::user_code() }),
);
// Four reads: down two levels, then two empty 2 MiB slots below the page's table.
assert_eq!(m.next_mapped(0, 4), Ok(NextMapped::Gap { resume: 0x40_0000 }));
// Three reads down, then 509 empty slots of the page's own table.
assert_eq!(m.next_mapped(0x40_1000, 512), Ok(NextMapped::Gap { resume: 0x5f_e000 }));
# drop(m);
# for p in tables.borrow_mut().drain(..) {
#     // SAFETY: each `p` came from `Box::into_raw` above and is registered exactly once.
#     unsafe { drop(Box::from_raw(p)) };
# }
```
