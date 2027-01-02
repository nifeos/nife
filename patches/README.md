# Patches carried against upstream projects

One file per patch, in `git format-patch` form, applied with `git am`. Each exists to be
upstreamed. An entry leaves this directory when the pin that needed it advances past a release
containing the fix.

No patch is carried here today. `patches/std-nife/` holds nife's `std` platform-abstraction-layer
overlay, which is nife's own code and not an upstream patch.
