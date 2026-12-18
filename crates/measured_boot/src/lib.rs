//! Measured boot: the hash the kernel checks the progenitor against (milestone 22 (trusted init:
//! verify it, and shrink what a broken one can do) phase B.1). The kernel hashes the entry it is
//! about to load against a trust root `kernel/build.rs` compiles into its image, and refuses to
//! enter userspace on a mismatch (DECISIONS §14 (the project's direction)).
//!
//! The SHA-256 hash and the digest-text codec live in `partsfoundry/sha256_digest`, pinned by this
//! crate's manifest, and this crate re-exports their names for its callers. The measurement
//! manifest and the boot-verdict decision stay here. See
//! `nifeos/record:notes/trusted-init/measured-boot.md`.
//!
//! Name: ratified 2026-08-01 (calef, milestone 63), replacing `measure`. Refused `measure` (a verb,
//! and generic enough to name almost anything). "Measured boot" is the standard term for boot-time
//! hashing, so the new name also buys the recognition a reader arrives with.

#![no_std]

// The crate is `no_std` because the kernel links it. Its tests run on the host and want `Vec` and
// `String` to build tampered inputs, so the test build pulls `std` back in explicitly.
#[cfg(test)]
extern crate std;

// The hash and the digest-text codec live in `partsfoundry/sha256_digest` now; the names below
// are the ones nife's callers already use, re-exported so that nothing in the tree names the new
// crate directly. The measurement and boot-verdict code below stays here.
pub use sha256_digest::{
    DIGEST_BYTES, DIGEST_TEXT_BYTES, Digest, DigestTextError, SHA256_LABEL, Sha256, digest_text,
    hex, parse_digest, sha256,
};

/// One entry of a trust root: "the program called `name` must hash to `digest`."
///
/// The kernel's copy is generated into its image by `kernel/build.rs` from the archive the build
/// just packed, so the check means "this kernel runs exactly this progenitor" with no key
/// management.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measurement {
    /// The nifefs archive name this digest was measured for (`"progenitor"`, `"report_child_builder"`).
    pub name: &'static str,
    /// The expected SHA-256 of the program's bytes.
    pub digest: Digest,
}

/// Why a program was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// The trust root says nothing about a program by this name, so we cannot vouch for it. This
    /// is a refusal, not a pass: an empty or stale trust root must fail closed, or the whole check
    /// evaporates the first time someone builds the kernel without the build step that fills it in.
    Unmeasured,
    /// The bytes hashed to something other than what the trust root says they must.
    Mismatch,
}

/// The digest the trust root demands for `name`, if it names it at all.
pub fn expected(root: &[Measurement], name: &str) -> Option<Digest> {
    root.iter().find(|m| m.name == name).map(|m| m.digest)
}

/// Check an already-computed digest against the trust root.
///
/// Split out from [`verify`] so the kernel can hash a region in pieces. A plain `==`, because the
/// expected value is public and there is no secret for a timing side channel to leak.
pub fn verify_digest(root: &[Measurement], name: &str, digest: &Digest) -> Result<(), VerifyError> {
    match expected(root, name) {
        None => Err(VerifyError::Unmeasured),
        Some(want) if want == *digest => Ok(()),
        Some(_) => Err(VerifyError::Mismatch),
    }
}

/// Hash `bytes` and check them against the trust root's entry for `name`.
///
/// # Examples
///
/// Verification is a lookup by name and a comparison, and the two ways it can fail are distinct
/// on purpose: a component nobody measured is a different problem from one that changed.
///
/// ```
/// use measured_boot::{Measurement, sha256, verify, VerifyError};
///
/// let root = [Measurement { name: "progenitor", digest: sha256(b"the real progenitor") }];
///
/// assert!(verify(&root, "progenitor", b"the real progenitor").is_ok());
/// assert_eq!(verify(&root, "progenitor", b"a tampered progenitor"), Err(VerifyError::Mismatch));
///
/// // A name the trust root says nothing about is a REFUSAL, not a pass. An empty or stale root
/// // must fail closed, or the check evaporates the first time someone skips the build step that
/// // fills it in.
/// assert_eq!(verify(&root, "stowaway", b"anything"), Err(VerifyError::Unmeasured));
/// assert_eq!(verify(&[], "progenitor", b"the real progenitor"), Err(VerifyError::Unmeasured));
/// ```
pub fn verify(root: &[Measurement], name: &str, bytes: &[u8]) -> Result<(), VerifyError> {
    verify_digest(root, name, &sha256(bytes))
}

/// The archive entry that carries the progenitor's measurement table (milestone 104 (the
/// measurement continues past init)). The progenitor is in the archive it would measure, so its
/// table is an archive entry the kernel's trust root names, vouched for as the progenitor is. See
/// `nifeos/record:notes/trusted-init/measured-boot.md`.
///
/// The entry name is provisional and fits under `nifefs`'s `MAXIMUM_NAME_BYTES = 32`. A string two
/// programs agree on sits outside `script/names`' four surfaces, so this paragraph is its whole
/// record; it does not wear the `Name:` spelling, which milestone 283 (one provenance block per
/// file, in the spelling the parse reads) reserved for the crate's one block.
pub const PROGRAM_MEASUREMENTS: &str = "program_measurements";

/// The archive entry the kernel enters as the boot program, whose digest a loader hands over as
/// `nife.progenitor` ([`loader_digests`]). The kernel, the packer that writes the words for QEMU
/// and `uefi_loader`'s build all name it, so it lives here (rule 7). Like
/// [`PROGRAM_MEASUREMENTS`], a string two programs agree on, provisional, and this paragraph is its
/// record.
///
/// Name: provisional, minted 2026-11-01 (UTC) by
/// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
pub const PROGENITOR: &str = "progenitor";

/// A manifest line [`manifest_entries`] could not read, and why.
///
/// Name: provisional 2026-10-07 (UTC), lane/digest-label, with [`digest_text`]. Not ratified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadLine<'a> {
    /// The line itself, trimmed, so a caller can name it.
    pub line: &'a str,
    /// What was wrong with its digest.
    pub why: DigestTextError,
}

/// The measurement manifest format, one entry per line: a name, one space, and the digest's text
/// form ([`digest_text`]); blank lines and `#` comments are skipped. Yields borrowed names and
/// never allocates. `Err` carries the line and the reason; a caller that skips errors still fails
/// closed ([`VerifyError::Unmeasured`]). See `nifeos/record:notes/trusted-init/measured-boot.md`.
///
/// ```
/// use measured_boot::{manifest_entries, DigestTextError};
///
/// let text = "# a comment\n\
///             console sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n\
///             \n\
///             old e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n\
///             oops not-a-digest\n";
/// let mut it = manifest_entries(text);
/// assert_eq!(it.next().unwrap().unwrap().0, "console");
/// let old = it.next().unwrap().unwrap_err();
/// assert_eq!(old.why, DigestTextError::Unlabeled);
/// assert_eq!(it.next().unwrap().unwrap_err().line, "oops not-a-digest");
/// assert!(it.next().is_none());
/// ```
pub fn manifest_entries(text: &str) -> impl Iterator<Item = Result<(&str, Digest), BadLine<'_>>> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let bad = |why| BadLine { line, why };
            let (name, digest) = line.split_once(' ').ok_or(bad(DigestTextError::Missing))?;
            let digest = parse_digest(digest.trim()).map_err(bad)?;
            Ok((name, digest))
        })
}

/// The digest a manifest demands for `name`, if it names it at all. The runtime counterpart of
/// [`expected`]: same question, asked of text read at boot rather than of a compiled-in table.
pub fn expected_in_manifest(text: &str, name: &str) -> Option<Digest> {
    manifest_entries(text)
        .flatten()
        .find(|(n, _)| *n == name)
        .map(|(_, d)| d)
}

/// Hash `bytes` and check them against a manifest's entry for `name`.
///
/// The lookup happens before the hash, so a name the table does not mention is a refusal that
/// costs nothing to reach. The verdicts are [`verify`]'s: a name the manifest says nothing about is
/// [`VerifyError::Unmeasured`], so a table that failed to generate vouches for nothing.
pub fn verify_in_manifest(text: &str, name: &str, bytes: &[u8]) -> Result<(), VerifyError> {
    match expected_in_manifest(text, name) {
        None => Err(VerifyError::Unmeasured),
        Some(want) if want == sha256(bytes) => Ok(()),
        Some(_) => Err(VerifyError::Mismatch),
    }
}

/// What a loader found when it asked an archive for a program, after the table had its say.
///
/// Nothing runs that the table will not vouch for, so `elf` is `None` whenever the entry is
/// missing, refused or not an ELF. `unvouched` tells the absence (a build left it out) from the
/// refusal (a security event the boot reports). `Default` is the absence, derived on purpose
/// (milestone 246): it is fail-safe, and it lets `cargo mutants` test [`verdict`]. See
/// `nifeos/record:notes/trusted-init/measured-boot.md`.
#[derive(Default)]
pub struct Verdict<'a> {
    /// The parsed image, if and only if the table vouched for the bytes and they are an ELF.
    pub elf: Option<static_elf::Elf<'a>>,
    /// The archive had this entry and the table would not vouch for it.
    pub unvouched: bool,
}

/// Decide whether a program may be loaded: measure `bytes` against `table` under `name`, and hand
/// back the parsed image or a refusal. `bytes` is `None` when the archive lacks the entry (the
/// caller's `fs.read(name)`), which is not a refusal. `Unmeasured` and `Mismatch` both refuse. A
/// vouched program that is not an ELF reports `unvouched: false` with no image: a build defect.
///
/// # Examples
///
/// ```
/// use measured_boot::{sha256, digest_text, verdict};
///
/// let swish = b"the real swish";
/// let d = digest_text(&sha256(swish));
/// let table = std::format!("swish {}\n", std::str::from_utf8(&d).unwrap());
///
/// // Substituted bytes: the archive had it, and the table would not vouch for it.
/// let v = verdict(&table, "swish", Some(b"a tampered swish"));
/// assert!(v.unvouched);
/// assert!(v.elf.is_none());
///
/// // A name the table never mentions is the same refusal, not a pass.
/// let v = verdict(&table, "stowaway", Some(&b"anything"[..]));
/// assert!(v.unvouched);
///
/// // Absent from the archive is a DIFFERENT answer: nothing was substituted.
/// let v = verdict(&table, "swish", None);
/// assert!(!v.unvouched);
/// assert!(v.elf.is_none());
/// ```
///
/// Names **provisional** (milestone 246 (measured boot's refusal path is tested by nothing)'s
/// lane): `verdict` and [`Verdict`] sit beside [`verify`] and [`verify_in_manifest`]; public names
/// are an architect's (milestone 160 (review the public function names)).
pub fn verdict<'a>(table: &str, name: &str, bytes: Option<&'a [u8]>) -> Verdict<'a> {
    let Some(bytes) = bytes else {
        return Verdict {
            elf: None,
            unvouched: false,
        };
    };
    if verify_in_manifest(table, name, bytes).is_err() {
        return Verdict {
            elf: None,
            unvouched: true,
        };
    }
    Verdict {
        elf: static_elf::Elf::parse(bytes).ok(),
        unvouched: false,
    }
}

#[doc = include_str!("loader_digests.md")]
/// Name: provisional, minted 2026-11-01 (UTC) by
/// milestone/695-the-kernel-trusts-two-digests-from-the-loader. Considered a crate of its own (one
/// more name for 80 lines that only reuse this crate's digest text) and `boot_slot` (which holds the
/// chooser's words but not digests).
pub mod loader_digests {
    use super::{DIGEST_TEXT_BYTES, Digest, DigestTextError, digest_text, parse_digest};

    /// The progenitor's word's key, `=` included, as ruled 2026-11-01 (UTC).
    ///
    /// Name: provisional, minted 2026-11-01 (UTC) by
    /// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
    pub const PROGENITOR_KEY: &str = "nife.progenitor=";

    /// The table's word's key, `=` included. The word `nife.base` was ruled 2026-11-01 (UTC).
    ///
    /// Name: provisional, minted 2026-11-01 (UTC) by
    /// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
    pub const BASE_KEY: &str = "nife.base=";

    /// The length of both words and the one space between them: what [`encode`] writes, and what a
    /// loader adds to the command line it already writes.
    ///
    /// Name: provisional, minted 2026-11-01 (UTC) by
    /// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
    pub const MAXIMUM_BYTES: usize =
        PROGENITOR_KEY.len() + DIGEST_TEXT_BYTES + 1 + BASE_KEY.len() + DIGEST_TEXT_BYTES;

    /// The two facts, decoded.
    ///
    /// Name: provisional, minted 2026-11-01 (UTC) by
    /// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct LoaderDigests {
        /// The SHA-256 of the archive's progenitor entry.
        pub progenitor: Digest,
        /// The SHA-256 of the archive's [`super::PROGRAM_MEASUREMENTS`] entry.
        pub base: Digest,
    }

    /// Which of the two words a [`Refusal`] is about.
    ///
    /// Name: provisional, minted 2026-11-01 (UTC) by
    /// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Word {
        /// `nife.progenitor=`.
        Progenitor,
        /// `nife.base=`.
        Base,
    }

    impl Word {
        /// The word's key without its `=`, for a diagnostic.
        ///
        /// Name: provisional, minted 2026-11-01 (UTC) by
        /// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
        #[must_use]
        pub fn key(self) -> &'static str {
            let key = match self {
                Word::Progenitor => PROGENITOR_KEY,
                Word::Base => BASE_KEY,
            };
            &key[..key.len() - 1]
        }
    }

    /// Why a command line does not carry the two digests. Every one halts the boot: the kernel has
    /// no second source for either fact.
    ///
    /// Name: provisional, minted 2026-11-01 (UTC) by
    /// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Refusal {
        /// No word with this key: a loader that does not write it, or a boot with no line at all.
        Missing(Word),
        /// The key appears twice. Refused rather than taking either, since two values for one fact
        /// mean the line was assembled by two writers and only one of them is the loader.
        Repeated(Word),
        /// The value after the key is not a digest's text form.
        Malformed(Word, DigestTextError),
    }

    /// Write both words into `out`, progenitor first, returning [`MAXIMUM_BYTES`], or **0 when
    /// `out` is shorter**. Zero rather than a panic for `boot_slot::cmdline::encode`'s reason: the
    /// caller may be a loader with no console left, and a line without the words is a boot the
    /// kernel refuses by name.
    ///
    /// Name: provisional, minted 2026-11-01 (UTC) by
    /// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
    #[must_use]
    pub fn encode(digests: &LoaderDigests, out: &mut [u8]) -> usize {
        if out.len() < MAXIMUM_BYTES {
            return 0;
        }
        let mut n = 0;
        for piece in [
            PROGENITOR_KEY.as_bytes(),
            &digest_text(&digests.progenitor),
            b" ",
            BASE_KEY.as_bytes(),
            &digest_text(&digests.base),
        ] {
            out[n..n + piece.len()].copy_from_slice(piece);
            n += piece.len();
        }
        n
    }

    /// Read both words out of a whole command line. Other words are ignored, in any order; each
    /// key must appear exactly once and carry a digest in [`parse_digest`]'s grammar.
    ///
    /// Name: provisional, minted 2026-11-01 (UTC) by
    /// milestone/695-the-kernel-trusts-two-digests-from-the-loader.
    pub fn parse(cmdline: &str) -> Result<LoaderDigests, Refusal> {
        Ok(LoaderDigests {
            progenitor: one(cmdline, Word::Progenitor)?,
            base: one(cmdline, Word::Base)?,
        })
    }

    /// The one value of `word` on `cmdline`.
    fn one(cmdline: &str, word: Word) -> Result<Digest, Refusal> {
        let key = match word {
            Word::Progenitor => PROGENITOR_KEY,
            Word::Base => BASE_KEY,
        };
        let mut values = cmdline
            .split_ascii_whitespace()
            .filter_map(|w| w.strip_prefix(key));
        let value = values.next().ok_or(Refusal::Missing(word))?;
        if values.next().is_some() {
            return Err(Refusal::Repeated(word));
        }
        parse_digest(value).map_err(|why| Refusal::Malformed(word, why))
    }

    #[cfg(test)]
    mod tests {
        use std::format;
        use std::string::String;

        use super::super::{DigestTextError, sha256};
        use super::*;

        fn sample() -> LoaderDigests {
            LoaderDigests {
                progenitor: sha256(b"progenitor"),
                base: sha256(b"program_measurements"),
            }
        }

        fn words(d: &LoaderDigests) -> String {
            let mut out = [0u8; MAXIMUM_BYTES];
            let n = encode(d, &mut out);
            assert_eq!(n, MAXIMUM_BYTES);
            String::from(core::str::from_utf8(&out[..n]).unwrap())
        }

        /// **What a loader writes is what the kernel reads**, alone and among the other words every
        /// loader writes, in either position.
        #[test]
        fn the_kernel_reads_back_what_a_loader_writes() {
            let d = sample();
            let w = words(&d);
            assert_eq!(parse(&w), Ok(d));
            let screen = "screen=0x80000000,800,600,3200,bgrx";
            assert_eq!(parse(&format!("{screen} {w} boot-slot=0")), Ok(d));
            assert_eq!(parse(&format!("{w} boot-medium=nvme")), Ok(d));
            // Swapped, the two digests are read by key and not by position.
            let (first, second) = w.split_once(' ').unwrap();
            assert_eq!(parse(&format!("{second} {first}")), Ok(d));
        }

        /// The words are exactly the proposal's: the key, then the digest text.
        #[test]
        fn the_words_are_keyed_digest_text() {
            let d = sample();
            let w = words(&d);
            let p = digest_text(&d.progenitor);
            let b = digest_text(&d.base);
            let want = format!(
                "nife.progenitor={} nife.base={}",
                core::str::from_utf8(&p).unwrap(),
                core::str::from_utf8(&b).unwrap()
            );
            assert_eq!(w, want);
        }

        #[test]
        fn a_short_buffer_writes_nothing() {
            let mut out = [0u8; MAXIMUM_BYTES - 1];
            assert_eq!(encode(&sample(), &mut out), 0);
            assert!(out.iter().all(|&b| b == 0));
        }

        /// **Every way a line can lack a fact is a refusal that names it.**
        #[test]
        fn each_missing_repeated_or_malformed_word_is_refused_by_name() {
            let d = sample();
            let w = words(&d);
            let (progenitor, base) = w.split_once(' ').unwrap();

            assert_eq!(parse(""), Err(Refusal::Missing(Word::Progenitor)));
            assert_eq!(parse(base), Err(Refusal::Missing(Word::Progenitor)));
            assert_eq!(parse(progenitor), Err(Refusal::Missing(Word::Base)));
            assert_eq!(
                parse(&format!("{w} {base}")),
                Err(Refusal::Repeated(Word::Base))
            );
            assert_eq!(
                parse(&format!("{progenitor} {w}")),
                Err(Refusal::Repeated(Word::Progenitor))
            );
            assert_eq!(
                parse(&format!("{progenitor} nife.base=")),
                Err(Refusal::Malformed(Word::Base, DigestTextError::Missing))
            );
            let bare = &base[BASE_KEY.len() + "sha256:".len()..];
            assert_eq!(
                parse(&format!("nife.progenitor={bare} {base}")),
                Err(Refusal::Malformed(
                    Word::Progenitor,
                    DigestTextError::Unlabeled
                ))
            );
            assert_eq!(
                parse(&format!("{progenitor} nife.base=sha256:abc")),
                Err(Refusal::Malformed(Word::Base, DigestTextError::NotHex))
            );
        }

        /// A key that merely starts the same way is a different word, and a key is case-exact.
        #[test]
        fn only_the_exact_keys_count() {
            let d = sample();
            let w = words(&d);
            let (progenitor, base) = w.split_once(' ').unwrap();
            let lookalike = base.replacen("nife.base=", "nife.base_old=", 1);
            assert_eq!(
                parse(&format!("{progenitor} {lookalike}")),
                Err(Refusal::Missing(Word::Base))
            );
            let shouting = base.replacen("nife.base=", "NIFE.BASE=", 1);
            assert_eq!(
                parse(&format!("{progenitor} {shouting}")),
                Err(Refusal::Missing(Word::Base))
            );
            assert_eq!(Word::Progenitor.key(), "nife.progenitor");
            assert_eq!(Word::Base.key(), "nife.base");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::vec;
    use std::vec::Vec;

    use super::*;

    /// The three verdicts the boot path can get, including the one that matters most: a trust root
    /// that does not mention the program is a **refusal**. A kernel built without the measurement
    /// step must not boot an unmeasured progenitor.
    #[test]
    fn verification_accepts_the_measured_bytes_and_refuses_everything_else() {
        let root = [Measurement {
            name: "progenitor",
            digest: sha256(b"the real progenitor"),
        }];
        assert_eq!(verify(&root, "progenitor", b"the real progenitor"), Ok(()));
        assert_eq!(
            verify(&root, "progenitor", b"the real progenitor!"),
            Err(VerifyError::Mismatch)
        );
        assert_eq!(
            verify(&root, "hello", b"the real progenitor"),
            Err(VerifyError::Unmeasured)
        );
        assert_eq!(
            verify(&[], "progenitor", b"the real progenitor"),
            Err(VerifyError::Unmeasured)
        );
    }

    /// The manifest is the second link of the chain (milestone 104): the kernel vouches for this
    /// text, and the progenitor decides what to load from it. So the same three verdicts have to hold when
    /// the trust root is *text read at boot* rather than a table compiled into an image, and the
    /// `Unmeasured` one has to hold hardest: a table that failed to generate, or one whose line for
    /// a program is malformed, must refuse that program rather than wave it through.
    #[test]
    fn a_manifest_gives_the_same_three_verdicts_a_compiled_in_trust_root_does() {
        let console = b"the real console".as_slice();
        let hexed = digest_text(&sha256(console));
        let hexed = core::str::from_utf8(&hexed).unwrap();
        let bare = &hexed[SHA256_LABEL.len() + 1..];
        let text = std::format!(
            "# generated by cargo xtask\nconsole {hexed}\nbroken deadbeef\nunlabeled {bare}\n"
        );

        assert_eq!(verify_in_manifest(&text, "console", console), Ok(()));
        assert_eq!(
            verify_in_manifest(&text, "console", b"a tampered console"),
            Err(VerifyError::Mismatch)
        );
        assert_eq!(
            verify_in_manifest(&text, "swish", console),
            Err(VerifyError::Unmeasured),
            "a name the table does not mention is a refusal"
        );
        assert_eq!(
            verify_in_manifest(&text, "broken", b"deadbeef"),
            Err(VerifyError::Unmeasured),
            "a malformed line must refuse its program, not vouch for it"
        );
        assert_eq!(
            verify_in_manifest(&text, "unlabeled", console),
            Err(VerifyError::Unmeasured),
            "a digest from before the label existed vouches for nothing"
        );
        assert_eq!(
            verify_in_manifest("", "console", console),
            Err(VerifyError::Unmeasured),
            "an empty table vouches for nothing"
        );
    }

    /// A minimal, genuinely parseable ELF64 for this host's architecture.
    ///
    /// Hand-rolled rather than borrowed from `elf`'s own test builder, which is private to that
    /// crate. One `PT_LOAD` segment, readable and executable, with the entry point inside it, which
    /// is the least `static_elf::Elf::parse` accepts. `static_elf::NATIVE_MACHINE` exists for exactly this: a
    /// forged header has to write *some* machine number and the native one is what gets past the
    /// machine check.
    fn tiny_elf() -> Vec<u8> {
        const EHDR: usize = 64;
        const PHDR: usize = 56;
        let entry: u64 = 0x40_0000;
        let code = [0xaau8; 16];

        let mut out = vec![0u8; EHDR + PHDR];
        out[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        out[4] = 2; // ELFCLASS64
        out[5] = 1; // ELFDATA2LSB
        out[6] = 1; // EV_CURRENT
        out[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        out[18..20].copy_from_slice(&static_elf::NATIVE_MACHINE.to_le_bytes());
        out[24..32].copy_from_slice(&entry.to_le_bytes());
        out[32..40].copy_from_slice(&(EHDR as u64).to_le_bytes()); // e_phoff
        out[54..56].copy_from_slice(&(PHDR as u16).to_le_bytes());
        out[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum

        let ph = &mut out[EHDR..EHDR + PHDR];
        ph[0..4].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
        ph[4..8].copy_from_slice(&(static_elf::READABLE | static_elf::EXECUTABLE).to_le_bytes());
        ph[8..16].copy_from_slice(&((EHDR + PHDR) as u64).to_le_bytes()); // p_offset
        ph[16..24].copy_from_slice(&entry.to_le_bytes()); // p_vaddr
        ph[24..32].copy_from_slice(&entry.to_le_bytes()); // p_paddr
        ph[32..40].copy_from_slice(&(code.len() as u64).to_le_bytes()); // p_filesz
        ph[40..48].copy_from_slice(&(code.len() as u64).to_le_bytes()); // p_memsz

        out.extend_from_slice(&code);
        out
    }

    /// A one-line table vouching for `name`'s real bytes.
    fn table_for(name: &str, bytes: &[u8]) -> std::string::String {
        let d = digest_text(&sha256(bytes));
        std::format!("{name} {}\n", core::str::from_utf8(&d).unwrap())
    }

    /// **The test milestone 246 exists for.** Nothing in this tree took the refusing branch of the
    /// load-or-refuse decision until this ran: the boot gate proves it by booting a system whose
    /// table happens to be right, which exercises the accept path and never this one.
    ///
    /// Falsified by hand before it was committed: changing `unvouched: true` to `false` in
    /// [`verdict`]'s refusal arm turns this red, and turns nothing else in the tree red.
    #[test]
    fn substituted_bytes_are_refused_and_reported_as_unvouched() {
        let real = tiny_elf();
        let table = table_for("swish", &real);

        let mut tampered = real.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;

        let v = verdict(&table, "swish", Some(&tampered));
        assert!(
            v.unvouched,
            "a substituted program must be reported unvouched"
        );
        assert!(
            v.elf.is_none(),
            "a refused program must not come back as a loadable image"
        );

        // The other refusal, and it is the one an empty or stale table produces for everything: the
        // table says nothing about this name. `Unmeasured` and `Mismatch` are one answer here.
        let v = verdict(&table, "stowaway", Some(&real));
        assert!(v.unvouched);
        assert!(v.elf.is_none());

        let v = verdict("", "swish", Some(&real));
        assert!(v.unvouched, "an empty table vouches for nothing");
    }

    /// Absent and refused are different answers, and the difference is the whole reason [`Verdict`]
    /// has two fields instead of being an `Option`. A build that did not pack a program is not a
    /// security event; a program whose bytes were substituted is.
    #[test]
    fn an_absent_program_is_not_an_unvouched_one() {
        let real = tiny_elf();
        let table = table_for("swish", &real);

        let v = verdict(&table, "swish", None);
        assert!(
            !v.unvouched,
            "an entry the archive does not have was not substituted, and must not be announced as if it were"
        );
        assert!(v.elf.is_none());

        // And a name the table would refuse is *still* not unvouched when the archive lacks it:
        // there are no bytes to measure, so the table is never consulted.
        let v = verdict("", "absent", None);
        assert!(!v.unvouched);
    }

    /// The accept path, and the third `elf: None` case, which is neither of the other two. Bytes the
    /// table vouches for that are not an ELF report `unvouched: false`: the measurement did its job
    /// and the packaging did not, and calling that a refusal would put a security word on a build
    /// defect.
    #[test]
    fn a_vouched_program_parses_and_vouched_junk_is_not_called_unvouched() {
        let real = tiny_elf();
        let table = table_for("swish", &real);

        let v = verdict(&table, "swish", Some(&real));
        assert!(!v.unvouched);
        assert!(v.elf.is_some(), "vouched, well-formed bytes must load");

        let junk = b"not an elf at all";
        let table = table_for("swish", junk);
        let v = verdict(&table, "swish", Some(junk));
        assert!(
            !v.unvouched,
            "vouched-for junk is a build defect, not a substitution"
        );
        assert!(v.elf.is_none());
    }

    /// The format has exactly one definition, and `kernel/build.rs` reads it through this iterator
    /// too. A `#` comment, a blank line and CRLF-ish trailing space all appear in files people edit
    /// or diff, so they are skipped rather than reported; anything else that does not parse is
    /// reported with the line, because the build turns that into a hard error.
    #[test]
    fn manifest_parsing_skips_comments_and_reports_the_line_it_could_not_read() {
        let d = digest_text(&sha256(b"x"));
        let d = core::str::from_utf8(&d).unwrap();
        let text = std::format!("# header\n\n  wc {d}  \nno-space-here\nshort ab\n");
        let got: Vec<Result<(&str, Digest), BadLine>> = manifest_entries(&text).collect();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].unwrap().0, "wc");
        let missing = BadLine {
            line: "no-space-here",
            why: DigestTextError::Missing,
        };
        assert_eq!(got[1].unwrap_err(), missing);
        let short = BadLine {
            line: "short ab",
            why: DigestTextError::Unlabeled,
        };
        assert_eq!(got[2].unwrap_err(), short);
        assert_eq!(expected_in_manifest(&text, "wc"), Some(sha256(b"x")));
    }
}
