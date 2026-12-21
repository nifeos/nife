The two digests a loader hands the kernel. They are two words on the kernel's command line (§235
(the OS is built and updated from packages), T4 with T2): `nife.progenitor=sha256:<hex>`, the
boot program the kernel may enter, and `nife.base=sha256:<hex>`, the archive's
[`PROGRAM_MEASUREMENTS`] table (ruled 2026-11-01 UTC). The kernel checks the progenitor
against the first and the table against the second. On a device tree the words sit in
`/chosen/bootargs`; on x86_64 in the PVH command line, beside `boot-slot=`. Every writer
(`uefi_loader`, `xtask`'s archive packer for QEMU's `-append`, the board's boot script) calls
[`encode`], and the kernel calls [`parse`], so the two sides read one grammar (rule 7). See
`nifeos/record:notes/trusted-init/measured-boot.md`.

The words, their keys and the choice of the command line over binary `/chosen` properties were
ruled 2026-11-01 (UTC), question 1 of
`nifeos/record:design/roadmap/0999-how-the-loader-hands-the-kernel-two-digests.md`.

# Examples

```
use measured_boot::loader_digests::{self, LoaderDigests, Refusal, Word};
use measured_boot::sha256;

let digests = LoaderDigests { progenitor: sha256(b"progenitor"), base: sha256(b"table") };
let mut out = [0u8; loader_digests::MAXIMUM_BYTES];
let n = loader_digests::encode(&digests, &mut out);
let words = core::str::from_utf8(&out[..n]).unwrap();
assert!(words.starts_with("nife.progenitor=sha256:"));

// Beside the chooser's words, in any order, which is what the kernel reads.
let line = std::format!("boot-slot=1 {words} boot-medium=nvme");
assert_eq!(loader_digests::parse(&line), Ok(digests));

// A loader that wrote neither is a boot the kernel refuses to hand the archive to.
assert_eq!(loader_digests::parse("boot-slot=1"), Err(Refusal::Missing(Word::Progenitor)));
```

[`encode`]: loader_digests::encode
[`parse`]: loader_digests::parse
