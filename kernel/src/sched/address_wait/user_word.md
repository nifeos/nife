**The installed space's 32-bit word at `va`, through the direct map, for as long as `hold`
lives**, or `None` when the kernel must not touch it: `va` is not mapped, not user-accessible,
not writable when `access` is a write, mapped as device memory (`Flags::is_device`, which
write-combining implies), or names a frame the frame allocator does not hold as allocated RAM.

The walk and every access through the returned reference run under `hold`, which is `SPACES`
(`rank::MAPPINGS`), the lock every change to a user mapping takes: `MAP_INTO` and `UNMAP`
record and remove leaves under it, and `revoke::revoke_region` unmaps a region's pages and cuts
the page tables it paid for under it, before `memory_region::destroy` hands the frames back.
So while `hold` lives, no table this walk reads can be cut, and a frame the walk finds mapped
has not been unmapped, so it has not been freed and reused. The reference borrows `hold`, so it
cannot outlive the lock.

A device mapping is refused because the direct map does not reach every device (an aarch64
device page outside it is a data abort at EL1, which is fatal), and where it does, a load
would be a device read the program never made. The frame check is what the `SAFETY` argument
below rests on: every allocated RAM frame is in the direct map.

`va` is 4-aligned, which the callers check, so the word lies inside one page.
