**The ext4 server program**: [`ext4_server::Server`] serving an `rsext4` mount
([`rsext4_volume::mount_writable_with_clock`]) of the disk a block server drives, to every
client window the kernel maps, so a client of the file-service contract writes an ext4 volume
and Linux reads it back.

**Each reply follows its commit** ([`Server::handle_and_commit`]): a request that changed the
volume has its journal transaction committed before the program replies, so a server that dies
or a machine that loses power after a reply loses nothing that reply acknowledged. The
file-system contract promises less, durability at `SYNC` alone. RedoxFS commits each write
without a flush, so its reply survives a server death and not a power cut. A refused commit is
answered as the volume's error and retried before each later receive once
[`Server::commit_deadline`] has passed.

# Capability contract (the slots `redoxfs_server` takes, wired by `spawn_fs_server`)
- **slot 0**: an untyped budget, the heap's.
- **slot 1**: the block-service endpoint, `WRITE`.
- **slot 2**: the file-service endpoint, `READ`; a badge names a window and its subtree binding.
- **slot 3**: the readiness endpoint, `WRITE`. The program sends [`caretaker_start_conventions::READY`]
  once the volume is mounted, or [`MOUNT_REFUSED`] and exits; and, after a test's stop,
  [`UNMOUNTED`] or [`UNMOUNT_FAILED`].
- **slot 4** (optional): the clock page's `PageFrame`, `READ`, which the spawner maps read-only
  at [`CLOCK_VIRTUAL_ADDRESS`]. Without it, or before the clock is set, the first change
  carries [`rsext4_volume::FIXED_SECONDS`] and each later one a second more.
- **slot 5** (optional): [`WAKE_UP`], a notification bound to this program's thread, `WRITE`.
- **[`BLK_PAGE`]** and **[`FILE_PAGE`]**: the block channel and client windows, mapped as there.

**The first START argument may enable a test's stop** ([`STOP_ON_SEND`]) **or arm the crash
injector** (`inject`). Every boot but a test's passes `0`.

# BUGS

- A commit and its flushes for every mutating request cost write speed. §331 (when the ext4
  server commits its journal) sets the end state, a commit about every 5 seconds, and lists
  what must be true before the program stops committing per reply.
- `rsext4` writes its journal a block at a time: eight `CALL`s a create, where one would do.
- A volume never unmounted, every one but a test's, keeps its journal's recovery flag set
  between commits, so a reader of the partition while it is mounted finds a journal to replay.
- Every build carries the crash injector, which only the starter (never a client) can arm. A
  build feature, as `file_service_restart_probe` is, would keep it out of shipped images.
