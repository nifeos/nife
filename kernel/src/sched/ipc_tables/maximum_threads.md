The most threads that can be alive at once, whole machine: a documented limit of the image, so
spawn past it fails cleanly, as out-of-memory does. Several times the peak [`PEAK_THREADS`]
reports, which leaves room for many more concurrent programs than the boot runs. What scales
with it, and why 1024, are in nifeos/record:notes/ipc-tables-lock-inventory.md ("What the tables hold").

# BUGS

- Revocation still scans every live thread; milestone 183 (a physical-range index for
  capability holders) is the structural fix.
- The peak is a whole-boot high-water and cannot name the test that pushed it.
- A thread slot retires after 2^32 - 1 occupants (`generational_table` saturates rather than
  wrap), and a spawn loop at the fastest measured rate retires one about every 93 minutes, all
  1,024 in about 66 days, after which spawn fails until the next boot. Nothing sizes this
  table, or the other generational tables, against that time; notes/generational-names.md has
  the measurements.
- The tables sit in `.data` and not `.bss` (each static is not all zero bytes), and
  [`EMPTY_INSTALLED_TABLES`] is a second copy in `.rodata`. At these sizes that is about half a megabyte
  of the loaded image on each architecture. Zero-initialized storage beside the lock would put
  the tables in `.bss` and drop the copy.
