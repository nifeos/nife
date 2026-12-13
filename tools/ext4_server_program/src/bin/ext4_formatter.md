**`ext4_formatter`: make an ext4 filesystem in the Moho data partition**, on the target, with two
capabilities and no more: a block-service endpoint for one disk (`moho_abi::block`),
the power to destroy that disk, and an entropy endpoint (`moho_abi::entropy`), the power to
obtain random bytes. It is `mkfs` (`redoxfs_server/src/bin/mkfs.rs`) for the ext4 store, with the
same capability table, roles and report words, so `disk_service::start_maker` spawns either and
a caller tells them apart by the image alone. The format itself is `rsext4`'s, through
[`rsext4_volume::format`].

# What it does

1. Finds the Moho data partition by type GUID, never by name, as `mkfs` does.
2. Draws [`rsext4_volume::FORMAT_RANDOM_BYTES`] random bytes before the first write, for the
   filesystem's UUID and directory hash seed, so a refusal leaves the partition intact.
3. Formats through a [`PartitionBlocks`] bounded to the partition, so `rsext4` cannot address a
   byte outside it even by arithmetic error.
4. Mounts the new filesystem writable, writes `moho_abi::blank_disk::MADE_NAME`, and unmounts,
   so the partition holds a tree with a name in it rather than only a superblock, and a clean
   journal for `e2fsck -fn`.

# EXAMPLES

```text
  wired with a disk AND an entropy endpoint:    report: R_MADE, 12288 blocks, first block 3840
  wired with the disk and NO entropy endpoint:  report: R_NO_ENTROPY (partition untouched)
  wired with entropy and NO disk:               report: R_NO_DISK (nothing to write to)
  ROLE_CHECK on a partition it formatted:       report: R_FOUND, 49 (the file's length)
```

# BUGS

- Every time on the new filesystem is [`rsext4_volume::FIXED_SECONDS`]: it holds no clock
  capability, and adding one would blur the two-capability claim.
- It refuses a partition not 4096-aligned at both ends rather than rounding in, as `mkfs` does.
- The partition table is not checked against the disk's size.
- No progress, no resume, and no confirmation: it formats one partition of one disk.
- Each block is one `CALL`, as in the ext4 server program.
