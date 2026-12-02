//! **`cargo xtask base-image`**: compose an architecture's bootable image from packages.
//!
//! Milestone 909 (basalt composes the bootable image from its packages). The image is the kernel
//! plus the initial ramdisk the kernel hands the progenitor. nife's own build packs that ramdisk
//! from the tree; this composes it instead from `.nifepkg` archives, each checked against the
//! catalog that vouches for it, so a binary no package carries cannot reach the image.
//!
//! `packages/base-image.toml` lists the programs the image carries (milestone 611 (every program
//! and crate belongs to a package) owns the other direction: which package a program belongs to).
//! The list is the image's decision, not a package's: a package releases together, while an image
//! carries what it boots, and the two differ (the `boot` package's `uefi_loader` is a disk image
//! no initial ramdisk carries, and the `redoxfs` package also builds host tools).
//!
//! One-way, as every archive build already is: compose the archive, write the measurement manifest
//! the kernel build reads, then build the kernel. A kernel built before its archive has no trust
//! root and refuses to enter the progenitor.
//!
//! # EXAMPLES
//!
//! ```text
//! $ cargo xtask base-image aarch64
//! $ cargo xtask base-image riscv64 --from /tmp/basalt/rolling/targets \
//!       --catalog /tmp/basalt/rolling/metadata/stand-in-index --out /tmp/image-riscv
//! ```
//!
//! Without `--from`, the base packages are built from this tree first ([`build_packages`]), which
//! keeps nife's own image testable before basalt pins the commit.
//!
//! # BUGS
//!
//! - **The kernel is built here, not taken from a package.** It is firmware's entry, never an
//!   archive entry, and the `kernel` package declares crates and no programs, so this builds it
//!   from those crates. The binary claim is about the ramdisk, which is 909's "Done when".
//! - **The base image names no approval file** until a base program's note asks (909's `BUGS`).
//! - **`--boot` attaches no launch volume** (`launch.img`); milestone 990's `BUGS` says why.
//! - **The catalog lists only the packages the image used**, and under `--test` the test recipes'
//!   too; `jig` needs the fetched index for anything else, which is what `SOURCES_ENTRY` is for.
//! - **A package's digest is checked against the catalog it was handed.** That catalog's trust is
//!   the build that wrote it; the base packages record no digest of their own yet (909's BUGS).
//!
//! Name: provisional, minted 2026-10-28 (UTC) by lane milestone/909-basalt-composes-the-image.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use package_archive::Package;

use crate::composed_catalog::{
    add_recipe_lines, catalog_fits_a_page, parse_catalog, test_recipe_catalog,
};
use crate::host::workspace_root;

/// The file that says which programs an image carries.
const DEFINITION: &str = "packages/base-image.toml";

/// The catalog's file name in a packages directory, in `cargo xtask package`'s own shape.
const CATALOG: &str = "catalog";

/// The package whose programs a test image adds: `fixtures`, the test programs every archive
/// build packs. Its definition names its crate rather than its programs, so `--test` takes the
/// `[[bin]]` blocks `fixtures/Cargo.toml` declares (milestone 909).
const TEST_PACKAGE: &str = "fixtures";

/// What `packages/base-image.toml` says.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Definition {
    /// The version every base package is built at (provisional: one version for the base, because
    /// the packages release and are installed together).
    version: String,
    /// The archive entries the image carries, by program name.
    programs: Vec<String>,
    /// The image's approval file, when the definition names one: a path under the tree root that
    /// [`compose`] checks every package against. `None` composes the image without the check, which
    /// is the state until the base image's approval policy is written (909 item 3's BUGS).
    approval: Option<String>,
}

/// `cargo xtask base-image`, its arguments parsed.
#[derive(Debug, Default, PartialEq, Eq)]
struct Arguments {
    arch: Option<String>,
    /// Where the packages are, when they were built elsewhere.
    from: Option<String>,
    catalog: Option<String>,
    out: Option<String>,
    boot: bool,
    /// Build the release profile and strip the kernel, which is what a boot slot holds. Without it
    /// the x86_64 file is a debug build that the size check refuses.
    release: bool,
    /// Carry the `fixtures` package's programs too: the image a test boots, not the image a
    /// release ships.
    test: bool,
}

/// **Where a composed image comes from**: the definition it carries, the packages directory, that
/// directory's catalog, and where the kernel and archive are written. Name provisional
/// (2026-10-28 UTC).
struct Plan {
    definition: Definition,
    packages: PathBuf,
    catalog: PathBuf,
    out: PathBuf,
}

/// **The definition a test image carries**: `packages/base-image.toml`'s programs, then the
/// `fixtures` package's ([`test_package_programs`]), which no definition lists, then every other
/// program this tree's own image packs. The kernel's boot self-test runs two of the fixtures and the
/// shell's check types at the rest, and a release image carries none of them.
///
/// The last group is what lets the shell's check run on a composed image (milestone 909): it types
/// at `least_authority_demo` and `graphical_terminal`, which the tree's image carries and the base
/// definition leaves to packages installed later. Each still comes from the package that owns it.
///
/// `test` false returns the definition unchanged. A refusal says what could not be read; the
/// caller puts its verb in front of it.
fn with_test_programs(mut definition: Definition, test: bool) -> Result<Definition, String> {
    if test {
        for program in test_package_programs()?
            .into_iter()
            .chain(crate::archive::declared_programs()?.iter().cloned())
        {
            if !definition.programs.contains(&program) {
                definition.programs.push(program);
            }
        }
    }
    Ok(definition)
}

/// **The `std` programs the `fixtures` package carries in a test image**: the shell's check types
/// at `std_exerciser`, which the patched farm builds (`cargo xtask std-exerciser`) rather than this
/// workspace, so `fixtures/Cargo.toml` cannot list it.
const TEST_STD_PROGRAMS: [&str; 1] = ["std_exerciser"];

/// **The programs of the test image's `fixtures` package**: the `[[bin]]` blocks
/// `fixtures/Cargo.toml` declares, then [`TEST_STD_PROGRAMS`].
fn test_package_programs() -> Result<Vec<String>, String> {
    let mut programs = crate::archive::fixture_programs()?;
    programs.extend(TEST_STD_PROGRAMS.iter().map(|p| p.to_string()));
    Ok(programs)
}

/// **Read the definition and locate the packages**, adding a test image's programs
/// ([`with_test_programs`]). `None` when a step refused, having said why.
fn plan(arguments: &Arguments, arch: &str, root: &Path) -> Option<Plan> {
    let definition = match read_definition(root) {
        Ok(definition) => definition,
        Err(complaint) => {
            eprintln!("base-image: {complaint}");
            return None;
        }
    };
    let definition = match with_test_programs(definition, arguments.test) {
        Ok(definition) => definition,
        Err(complaint) => {
            eprintln!("base-image: {complaint}");
            return None;
        }
    };

    // The packages: built here from the tree, or named by the caller. A test image composed from
    // the caller's packages takes its test recipes' packages from there too ([`vouched_recipes`]),
    // so nothing is built here and the catalog vouches only for what the caller's build made.
    let packages = match arguments.from.as_deref() {
        Some(dir) => {
            if !Path::new(dir).is_dir() {
                eprintln!("base-image: --from {dir} is not a directory");
                return None;
            }
            let catalog = arguments
                .catalog
                .as_deref()
                .map_or_else(|| Path::new(dir).join(CATALOG), PathBuf::from);
            if !catalog.is_file() {
                eprintln!(
                    "base-image: the catalog {} is not a file",
                    catalog.display()
                );
                return None;
            }
            PathBuf::from(dir)
        }
        None => {
            if !build_packages(root, arch, &definition, arguments.test) {
                return None;
            }
            root.join("target/packages")
        }
    };
    let catalog = match arguments.catalog.as_deref() {
        Some(path) => PathBuf::from(path),
        None => packages.join(CATALOG),
    };
    let out = match arguments.out.as_deref() {
        Some(dir) => PathBuf::from(dir),
        None => composed_directory(arch),
    };
    Some(Plan {
        definition,
        packages,
        catalog,
        out,
    })
}

/// **`cargo xtask base-image`**: compose one architecture's kernel and initial ramdisk from
/// packages, and optionally boot it to the prompt.
pub(crate) fn base_image() -> bool {
    let arguments = match parse_arguments(std::env::args().skip(2).collect()) {
        Ok(arguments) => arguments,
        Err(complaint) => {
            eprintln!("base-image: {complaint}");
            return false;
        }
    };
    run(&arguments)
}

/// **The x86_64 release image `cargo xtask base-image x86_64 --release` composes**, for a gate that
/// stages its boot file into a slot (`cargo xtask update-boot`). The directory it wrote, or `None`
/// after saying why not. The boot file is `<dir>/esp/EFI/BOOT/BOOTX64.EFI` and the archive
/// `<dir>/initrd.img`.
pub(crate) fn compose_release_x86_64() -> Option<PathBuf> {
    let arguments = Arguments {
        arch: Some("x86_64".into()),
        release: true,
        ..Arguments::default()
    };
    run(&arguments).then(|| composed_directory("x86_64"))
}

/// **Where `base-image` writes an architecture's image when no `--out` names a place**:
/// `kernel`, `initrd.img`, on x86_64 `esp/`, and for a test image [`RECIPES`]`/`. `cargo xtask
/// swish-check --composed` boots what it finds here and seeds its disk from the recipe packages.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/909-swish-check-on-composed-image.
pub(crate) fn composed_directory(arch: &str) -> PathBuf {
    workspace_root().join(format!("target/base-image-{arch}"))
}

/// **Write the files that sit beside the archive**: the system manifest and the launch volume's
/// first generation. False when either could not be written.
fn write_companions(arch: &str, out: &Path, composed: &Composed) -> bool {
    match write_system_manifest(out, composed) {
        Ok(path) => println!("wrote {}", path.display()),
        Err(complaint) => {
            eprintln!("base-image ({arch}): {complaint}");
            return false;
        }
    }
    let Some(volume) = write_launch_volume(arch, out, &composed.first_generation) else {
        return false;
    };
    println!(
        "wrote {}: generation 1, {} bytes",
        volume.display(),
        composed.first_generation.len()
    );
    true
}

/// Compose, wrap and optionally boot what `arguments` asks for.
fn run(arguments: &Arguments) -> bool {
    let Some(arch) = arguments.arch.as_deref() else {
        eprintln!(
            "usage: cargo xtask base-image <aarch64|riscv64|x86_64> [--from <dir>] [--catalog <path>] [--out <dir>] [--test] [--release] [--boot]"
        );
        return false;
    };
    if arguments.release {
        crate::RELEASE.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let root = workspace_root();
    let Some(plan) = plan(arguments, arch, &root) else {
        return false;
    };
    let Plan {
        definition,
        packages,
        catalog,
        out,
    } = plan;

    let composed = match compose(
        &root,
        arch,
        &packages,
        &catalog,
        &definition,
        arguments.test,
    ) {
        Ok(composed) => composed,
        Err(complaint) => {
            eprintln!("base-image ({arch}): {complaint}");
            return false;
        }
    };
    let archive = out.join("initrd.img");
    if let Some(parent) = archive.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        eprintln!(
            "base-image ({arch}): cannot create {}: {e}",
            parent.display()
        );
        return false;
    }
    let sources = match crate::package::image_index_sources() {
        Ok(sources) => sources,
        Err(complaint) => {
            eprintln!("base-image ({arch}): {complaint}");
            return false;
        }
    };
    let Some((size, entries)) = crate::archive::write_archive_with(
        "base-image",
        arch,
        &archive.display().to_string(),
        "the composed image",
        &composed.blobs,
        &composed.catalog,
        &sources,
    ) else {
        return false;
    };
    println!(
        "{arch}: {} programs and {} archive entries from {} packages, {size} bytes",
        composed.blobs.len(),
        entries,
        composed.packages.len()
    );
    println!("wrote {}", archive.display());
    for (stem, digest) in &composed.packages {
        println!("  {stem} {digest}");
    }
    if !write_companions(arch, &out, &composed) {
        return false;
    }
    if let Err(complaint) = write_recipe_packages(&packages, &out, &composed.recipes) {
        eprintln!("base-image ({arch}): {complaint}");
        return false;
    }

    // The kernel last: it reads the measurement manifest the archive build just wrote.
    let Some(kernel) = build_kernel(arch, &out) else {
        return false;
    };
    println!("wrote {}", kernel.display());

    if arch == "x86_64" && !stage_boot_file(&kernel, &archive, &out, arguments.release) {
        return false;
    }

    if arguments.boot {
        let Some(runner) = runner(arch) else {
            return false;
        };
        if !crate::boot_check::boot_image(arch, runner, &kernel, &archive) {
            return false;
        }
    }
    true
}

/// **`cargo xtask base-packages`**: build every base package the image needs from this tree, into
/// `target/packages` with its catalog. The half of `base-image` a builder that composes elsewhere
/// runs first (milestone 909); it builds no image and no kernel.
///
/// `--test` adds the packages only the composed test image carries: `fixtures` (with
/// `std_exerciser`), whose programs the boot self-test and the shell's check run, and `demos`, which
/// owns a program the check types at. No release image carries either. It also packs every test
/// recipe under `packages/` (`greeting`, `dialer`, `run-by-path` and the rest), which the test
/// image's catalog vouches for and the shell's check installs or seeds, so
/// `base-image --from <dir> --test` composes from `<dir>` alone. A builder that composes
/// with `--test` asks for the same set here; the two flags are one decision, which is why
/// [`with_test_programs`] is their one reader.
pub(crate) fn base_packages() -> bool {
    let (arch, test) = match parse_base_packages_arguments(std::env::args().skip(2).collect()) {
        Ok(arguments) => arguments,
        Err(complaint) => {
            eprintln!("base-packages: {complaint}");
            eprintln!("usage: cargo xtask base-packages <aarch64|riscv64|x86_64> [--test]");
            return false;
        }
    };
    let root = workspace_root();
    let definition = match read_definition(&root) {
        Ok(definition) => definition,
        Err(complaint) => {
            eprintln!("base-packages: {complaint}");
            return false;
        }
    };
    let definition = match with_test_programs(definition, test) {
        Ok(definition) => definition,
        Err(complaint) => {
            eprintln!("base-packages: {complaint}");
            return false;
        }
    };
    if !build_packages(&root, &arch, &definition, test) {
        return false;
    }
    println!(
        "base-packages: every package in {DEFINITION}{} for {arch} is in target/packages",
        if test {
            " and the test image's own"
        } else {
            ""
        }
    );
    true
}

/// **`cargo xtask base-packages`, its arguments**: one architecture, and whether the packages are
/// for a test image. A pure function over the words, so the refusals are host-testable.
fn parse_base_packages_arguments(args: Vec<String>) -> Result<(String, bool), String> {
    let mut arch = None;
    let mut test = false;
    for word in args {
        match word.as_str() {
            "--test" => test = true,
            other if other.starts_with('-') => return Err(format!("unknown argument {other}")),
            other => {
                if arch.is_some() {
                    return Err(format!("one architecture only, not also {other}"));
                }
                arch = Some(other.to_string());
            }
        }
    }
    arch.map(|arch| (arch, test))
        .ok_or_else(|| "no architecture".to_string())
}

/// Parse the verb's arguments. A pure function over the words, so the refusals are host-testable.
fn parse_arguments(args: Vec<String>) -> Result<Arguments, String> {
    let mut parsed = Arguments::default();
    let mut rest = args.into_iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "--boot" => parsed.boot = true,
            "--release" => parsed.release = true,
            "--test" => parsed.test = true,
            "--arch" | "--from" | "--catalog" | "--out" => {
                let value = rest.next().ok_or_else(|| format!("{word} needs a value"))?;
                match word.as_str() {
                    "--arch" => parsed.arch = Some(value),
                    "--from" => parsed.from = Some(value),
                    "--catalog" => parsed.catalog = Some(value),
                    "--out" => parsed.out = Some(value),
                    _ => unreachable!(),
                }
            }
            other if parsed.arch.is_none() && !other.starts_with('-') => {
                parsed.arch = Some(other.to_string());
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(parsed)
}

/// Read `packages/base-image.toml`.
fn read_definition(root: &Path) -> Result<Definition, String> {
    let path = root.join(DEFINITION);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("could not read {}: {e}", path.display()))?;
    parse_definition(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Parse the image definition, refusing a key nobody reads so a misspelt `programs` is not an
/// empty image.
fn parse_definition(text: &str) -> Result<Definition, String> {
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| e.message().to_string())?;
    for key in table.keys() {
        if !["version", "programs", "approval"].contains(&key.as_str()) {
            return Err(format!("unknown key {key}"));
        }
    }
    let version = match table.get("version") {
        Some(toml::Value::String(value)) if !value.is_empty() => value.clone(),
        Some(_) => return Err("version is a non-empty string".to_string()),
        None => return Err("no version".to_string()),
    };
    let programs = match table.get("programs") {
        Some(toml::Value::Array(entries)) => entries
            .iter()
            .map(|entry| {
                entry
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| "programs is an array of non-empty names".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err("programs is an array of non-empty names".to_string()),
        None => return Err("no programs".to_string()),
    };
    let approval = match table.get("approval") {
        Some(toml::Value::String(value)) if !value.is_empty() => Some(value.clone()),
        Some(_) => return Err("approval is a non-empty path".to_string()),
        None => None,
    };
    if programs.is_empty() {
        return Err("programs is empty; an image carries at least a progenitor".to_string());
    }
    let mut sorted = programs.clone();
    sorted.sort();
    if let Some(pair) = sorted.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(format!("`{}` is listed twice", pair[0]));
    }
    Ok(Definition {
        version,
        programs,
        approval,
    })
}

/// **Which package each program belongs to**, read from `packages/*.package.toml`.
///
/// Only `name` and `programs` are read: `helpers/packages.py --check` is the format's strict
/// reader, and a second one here would be a second definition of the format. A program two
/// packages claim is refused, because the image would otherwise take whichever archive it read
/// last.
///
/// `test` adds the `fixtures` package's programs, which no definition lists: the package names its
/// crate and the manifest names its programs, so they are read from `fixtures/Cargo.toml` by
/// the same reader every archive build uses ([`crate::archive::fixture_programs`]).
fn program_owners(root: &Path, test: bool) -> Result<BTreeMap<String, String>, String> {
    let dir = root.join("packages");
    let mut owners = BTreeMap::new();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| format!("could not read {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".package.toml"))
        })
        .collect();
    paths.sort();
    for path in paths {
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("could not read {}: {e}", path.display()))?;
        let table: toml::Table = text
            .parse()
            .map_err(|e: toml::de::Error| format!("{}: {}", path.display(), e.message()))?;
        let Some(name) = table.get("name").and_then(toml::Value::as_str) else {
            continue;
        };
        let Some(toml::Value::Array(programs)) = table.get("programs") else {
            continue;
        };
        for program in programs.iter().filter_map(toml::Value::as_str) {
            if let Some(claimed) = owners.insert(program.to_string(), name.to_string()) {
                return Err(format!(
                    "`{program}` is declared by packages `{claimed}` and `{name}`"
                ));
            }
        }
    }
    if test {
        for program in test_package_programs()? {
            if let Some(claimed) = owners.insert(program.clone(), TEST_PACKAGE.to_string()) {
                return Err(format!(
                    "`{program}` is a `{TEST_PACKAGE}` program and is declared by package \
                     `{claimed}` too"
                ));
            }
        }
    }
    Ok(owners)
}

/// A package archive in the packages directory, read back once.
struct Archive {
    version: String,
    architecture: String,
    /// SHA-256 over the whole file, `sha256:<64 hex>`.
    digest: String,
}

/// **One package's archive for `arch`**, or why it is not there. Two files for one package and
/// architecture are refused rather than resolved by name order: a directory that holds two builds
/// of one version is a mistake and the image would silently take one.
fn find_archive(
    dir: &Path,
    packages: &BTreeMap<String, Vec<(String, Archive)>>,
    name: &str,
    arch: &str,
) -> Result<(String, Archive), String> {
    let entries = packages
        .get(name)
        .ok_or_else(|| format!("no archive for package `{name}` in {}", dir.display()))?;
    let mut matching = entries
        .iter()
        .filter(|(_, archive)| archive.architecture == arch)
        .map(|(stem, archive)| (stem.clone(), archive));
    let Some(first) = matching.next() else {
        return Err(format!(
            "package `{name}` has no archive for {arch} in {}",
            dir.display()
        ));
    };
    if let Some(second) = matching.next() {
        return Err(format!(
            "package `{name}` has two archives for {arch}: {} and {}",
            first.0, second.0
        ));
    }
    Ok((
        first.0.clone(),
        Archive {
            version: first.1.version.clone(),
            architecture: first.1.architecture.clone(),
            digest: first.1.digest.clone(),
        },
    ))
}

/// Read every `.nifepkg` in `dir`, grouped by package name.
fn read_archives(dir: &Path) -> Result<BTreeMap<String, Vec<(String, Archive)>>, String> {
    let mut packages: BTreeMap<String, Vec<(String, Archive)>> = BTreeMap::new();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("could not read {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext == "nifepkg")
        })
        .collect();
    paths.sort();
    for path in paths {
        let bytes =
            std::fs::read(&path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        let package = Package::parse(&bytes)
            .map_err(|e| format!("{} is not a package: {e:?}", path.display()))?;
        package.verify().map_err(|e| {
            format!(
                "{}: member {} does not match its digest",
                path.display(),
                e.index
            )
        })?;
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("{} has no name", path.display()))?
            .to_string();
        let expected = format!(
            "{}-{}-{}",
            package.name(),
            package.version(),
            package.architecture()
        );
        if stem != expected {
            return Err(format!(
                "{} is package `{expected}`; the file's name is the catalog's key",
                path.display()
            ));
        }
        let digest = crate::package::digest_label(&package_archive::sha256(&bytes));
        packages
            .entry(package.name().to_string())
            .or_default()
            .push((
                stem,
                Archive {
                    version: package.version().to_string(),
                    architecture: package.architecture().to_string(),
                    digest,
                },
            ));
    }
    Ok(packages)
}

/// What [`compose`] produced: the archive's entries and the catalog that goes into it.
struct Composed {
    /// `(entry name, bytes)`, in the order `packages/base-image.toml` lists them.
    blobs: Vec<(String, Vec<u8>)>,
    /// The catalog lines of exactly the packages the image used, and under `--test` the test
    /// recipes' after them ([`vouched_recipes`]).
    catalog: String,
    /// `(stem, digest)` for each package the image used.
    packages: Vec<(String, String)>,
    /// The stem of the package that carries the progenitor, one of [`Composed::packages`].
    progenitor: String,
    /// **Generation 1 of the image's installed-programs table**: the text the launch volume holds
    /// as `activation/1` (milestone 990 (the base image's first installed-programs table)).
    first_generation: String,
    /// The stems of the test recipes' packages the catalog vouches for, empty for a release image.
    recipes: Vec<String>,
}

/// The system manifest's file name beside the composed image (milestone 976 part 6; provisional).
const SYSTEM_MANIFEST: &str = "system-manifest";

/// The program the kernel enters, and so the package the system manifest must list.
const PROGENITOR: &str = "progenitor";

/// **Write the system manifest beside the composed image**: each package the image used with its
/// digest, in the encoding `system_manifest::render` fixes. The text is read back through the
/// reader the device uses and held to the packages it came from, so a file the updater would refuse
/// is never left on disk. The file names the progenitor's package on a line of its own, and that
/// package must be among the package lines.
fn write_system_manifest(out: &Path, composed: &Composed) -> Result<PathBuf, String> {
    let text = system_manifest_text(composed)?;
    let path = out.join(SYSTEM_MANIFEST);
    std::fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// The file's text for `composed`, checked against it. Split from the write so a test needs no disk.
fn system_manifest_text(composed: &Composed) -> Result<String, String> {
    let mut held: Vec<(&str, measured_boot::Digest)> = Vec::new();
    for (stem, label) in &composed.packages {
        let digest = measured_boot::parse_digest(label)
            .map_err(|why| format!("{stem}: digest {label} is unreadable ({why:?})"))?;
        held.push((stem.as_str(), digest));
    }
    let text = system_manifest::render(&composed.progenitor, &held)
        .map_err(|e| format!("system manifest: {e}"))?;
    let manifest = system_manifest::SystemManifest::parse(&text)
        .map_err(|e| format!("system manifest: wrote a file it cannot read: {e}"))?;
    manifest
        .check(&held)
        .map_err(|e| format!("system manifest: {e}"))?;
    if manifest.progenitor() != composed.progenitor {
        return Err(format!(
            "system manifest: wrote a progenitor line naming {}, not {}",
            manifest.progenitor(),
            composed.progenitor
        ));
    }
    Ok(text)
}

/// **The catalog's word on one package**: it must list the stem, and at exactly these bytes.
fn check_vouched(
    catalog_path: &Path,
    catalog: &BTreeMap<String, String>,
    stem: &str,
    digest: &str,
) -> Result<(), String> {
    let vouched = catalog.get(stem).ok_or_else(|| {
        format!(
            "{} lists no `{stem}`; a package the catalog does not vouch for cannot enter the \
             image",
            catalog_path.display()
        )
    })?;
    if vouched != digest {
        return Err(format!(
            "{stem}: the catalog records {vouched}, these bytes are {digest}"
        ));
    }
    Ok(())
}

/// **The image's approval file text**, when the definition names one, with its path.
fn read_approval_text(
    root: &Path,
    definition: &Definition,
) -> Result<Option<(PathBuf, String)>, String> {
    match &definition.approval {
        Some(relative) => {
            let path = root.join(relative);
            let text = std::fs::read_to_string(&path).map_err(|e| {
                format!(
                    "could not read the image's approval file {}: {e}",
                    path.display()
                )
            })?;
            Ok(Some((path, text)))
        }
        None => Ok(None),
    }
}

/// **The approval text a composition checks against**: the file the definition names, or for a
/// test image that names none, [`test_approval_text`] over the packages it carries.
fn image_approval_text(
    root: &Path,
    definition: &Definition,
    owners: &BTreeMap<String, String>,
    test: bool,
) -> Result<Option<(PathBuf, String)>, String> {
    Ok(match read_approval_text(root, definition)? {
        None if test => Some((
            PathBuf::from("the test image's approval"),
            test_approval_text(definition.programs.iter().filter_map(|p| owners.get(p))),
        )),
        named => named,
    })
}

/// **The approval a test image is composed against** when its definition names none: one entry per
/// package it carries, which allows nothing, except that the `fixtures` package may hold the network.
/// The fixtures overreach on purpose (`unreachable_network_witness` asks for the network, entropy
/// and the process domain, and is never given them), so the grant record would otherwise refuse
/// every test image for asking past an approval nobody wrote. A release image has no `fixtures`
/// package, so this never applies to one.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane
/// milestone/990-the-base-images-first-installed-programs-table.
fn test_approval_text<'a>(owners: impl Iterator<Item = &'a String>) -> String {
    let packages: BTreeSet<&String> = owners.collect();
    let mut text = String::from("approval = \"test-image\"\n");
    for package in packages {
        text.push_str(&format!("\n[package.{package}]\n"));
        if package == "fixtures" {
            text.push_str("network = true\n");
        }
        text.push_str("update = false\nremove = false\n");
    }
    text
}

/// The image's approval file read, with the path it came from; `None` when the image names none.
fn parse_approval(
    text: &Option<(PathBuf, String)>,
) -> Result<Option<(&Path, approval_file::File<'_>)>, String> {
    match text {
        Some((path, text)) => Ok(Some((
            path.as_path(),
            approval_file::File::parse(text).map_err(|e| format!("{}: {e:?}", path.display()))?,
        ))),
        None => Ok(None),
    }
}

/// How the approval answered the first generation: its name and the digest of its text.
fn answered_by<'a>(
    approval: &'a Option<(&Path, approval_file::File)>,
    text: &Option<(PathBuf, String)>,
) -> Option<installed_programs::Answered<'a>> {
    match (approval, text) {
        (Some((_, file)), Some((_, text))) => Some(installed_programs::Answered::Approval(
            file.name(),
            measured_boot::sha256(text.as_bytes()),
        )),
        _ => None,
    }
}

/// **Compose the archive's entries from packages**: for every program the definition names, the
/// member `bin/<program>` of the package that owns it, checked against the catalog.
/// **Compose one architecture's archive from the packages the definition names.** Each program
/// comes from its package's archive, checked against the catalog; when the definition names an
/// approval file, each package's manifest note is checked against it, and a package asking for more
/// than its entry allows refuses the composition, naming every extra grant (milestone 911 (scripted
/// installs grant only what the owner's approval file allows), 909 item 3).
fn compose(
    root: &Path,
    arch: &str,
    dir: &Path,
    catalog_path: &Path,
    definition: &Definition,
    test: bool,
) -> Result<Composed, String> {
    let owners = program_owners(root, test)?;
    let archives = read_archives(dir)?;
    let catalog_text = std::fs::read_to_string(catalog_path)
        .map_err(|e| format!("could not read {}: {e}", catalog_path.display()))?;
    let catalog =
        parse_catalog(&catalog_text).map_err(|e| format!("{}: {e}", catalog_path.display()))?;

    // The image's approval file, when the definition names one. Read and parsed before anything is
    // taken from an archive, so a file that does not parse refuses the composition rather than
    // leaving the check half-done.
    let approval_text = image_approval_text(root, definition, &owners, test)?;
    let approval = parse_approval(&approval_text)?;

    let mut blobs = Vec::new();
    // One per entry of `blobs`, in its order: the owning package and the member's digest and index,
    // which the first generation's rows and grants are read from after the loop.
    let mut rows: Vec<(String, installed_programs::Digest, usize)> = Vec::new();
    let mut extras: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut used: BTreeMap<String, String> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut progenitor: Option<String> = None;
    for program in &definition.programs {
        let owner = owners.get(program).ok_or_else(|| {
            format!(
                "`{program}` is in no package's `programs` line; the package that packs it must \
                 name it in packages/<name>.package.toml"
            )
        })?;
        let (stem, archive) = find_archive(dir, &archives, owner, arch)?;
        if archive.version != definition.version {
            return Err(format!(
                "package `{owner}` {arch} is version {}, and the image is {}",
                archive.version, definition.version
            ));
        }
        check_vouched(catalog_path, &catalog, &stem, &archive.digest)?;
        let path = dir.join(format!("{stem}.nifepkg"));
        let bytes =
            std::fs::read(&path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        let package = Package::parse(&bytes)
            .map_err(|e| format!("{}: not a package: {e:?}", path.display()))?;
        let member = format!("bin/{program}");
        let carried = (0..package.len())
            .find(|index| package.member_name(*index) == Some(member.as_str()))
            .and_then(|index| {
                Some(package_archive::Program {
                    name: program,
                    bytes: package.member(index)?,
                    digest: package.member_digest(index)?,
                    member: index,
                })
            })
            .ok_or_else(|| {
                format!(
                    "{stem} carries no `{member}`, so package `{owner}` does not own `{program}` \
                     as its definition says"
                )
            })?;
        let asks = asks_of_carried(&carried)?;
        if let Some((path, approval)) = &approval {
            extras
                .entry(owner.clone())
                .or_default()
                .extend(extra_asks(path, approval, owner, &asks)?);
        }
        rows.push((owner.clone(), carried.digest, carried.member));
        blobs.push((program.clone(), carried.bytes.to_vec()));
        if program == PROGENITOR {
            progenitor = Some(stem.clone());
        }
        if used.insert(stem.clone(), archive.digest.clone()).is_none() {
            order.push(stem);
        }
    }

    if let Some((path, _)) = &approval {
        check_approval(path, &extras)?;
    }

    let progenitor = progenitor.ok_or_else(|| {
        format!("the image carries no `{PROGENITOR}`, so there is nothing to enter")
    })?;

    let first_generation =
        first_generation_of(&blobs, &rows, answered_by(&approval, &approval_text))?;

    let mut text = String::new();
    for stem in &order {
        text.push_str(&format!("{stem} {}\n", used[stem]));
    }
    let recipes = if test {
        let stems = crate::package::recipe_stems(root, arch)?;
        let lines = vouched_recipes(arch, dir, catalog_path, &catalog, &archives, &stems)?;
        add_recipe_lines(&mut text, &lines)?;
        stems
    } else {
        Vec::new()
    };
    catalog_fits_a_page(arch, &text)?;
    Ok(Composed {
        progenitor,
        blobs,
        catalog: text,
        packages: order
            .into_iter()
            .map(|stem| {
                let digest = used[&stem].clone();
                (stem, digest)
            })
            .collect(),
        first_generation,
        recipes,
    })
}

/// **The catalog lines of this tree's test recipes, each taken from the packages in `dir`**
/// (milestone 909 (basalt composes the bootable image from its packages)). A test image's catalog
/// vouches for every package its shell's check installs or seeds (`greeting`, `dialer`,
/// `run-by-path` and the rest), and `stems` ([`crate::package::recipe_stems`]) names them. Each
/// must be in `dir` and in the catalog the composer was handed, at the same digest, as a base
/// package must: a composed image vouches only for packages a package build made, never for
/// programs built in the composing checkout. `cargo xtask base-packages <arch> --test` packs them.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/909-recipe-packages-from-basalt.
fn vouched_recipes(
    arch: &str,
    dir: &Path,
    catalog_path: &Path,
    catalog: &BTreeMap<String, String>,
    archives: &BTreeMap<String, Vec<(String, Archive)>>,
    stems: &[String],
) -> Result<String, String> {
    let mut lines = String::new();
    for stem in stems {
        let archive = archives
            .values()
            .flatten()
            .find_map(|(found, archive)| (found == stem).then_some(archive))
            .ok_or_else(|| {
                format!(
                    "`{stem}` is one of this tree's test recipes and {} holds no \
                     `{stem}.nifepkg`; `cargo xtask base-packages {arch} --test` packs it",
                    dir.display()
                )
            })?;
        check_vouched(catalog_path, catalog, stem, &archive.digest)?;
        lines.push_str(&format!("{stem} {}\n", archive.digest));
    }
    Ok(lines)
}

/// **Where a composed test image's recipe packages are copied**, under its directory: the
/// packages its catalog vouches for and the shell's check seeds its disk from and serves
/// (`crate::disk`). Name: provisional, minted 2026-12-02 (UTC) by
/// lane/909-recipe-packages-from-basalt.
pub(crate) const RECIPES: &str = "recipes";

/// **Copy the recipe packages [`vouched_recipes`] read from `dir` to `<out>/`[`RECIPES`]**,
/// replacing what an earlier composition left there, so the shell's check reads exactly the
/// packages this image's catalog vouches for. `stems` empty (a release image) removes the
/// directory.
fn write_recipe_packages(dir: &Path, out: &Path, stems: &[String]) -> Result<(), String> {
    let recipes = out.join(RECIPES);
    match std::fs::remove_dir_all(&recipes) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("could not remove {}: {e}", recipes.display())),
    }
    if stems.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(&recipes)
        .map_err(|e| format!("could not create {}: {e}", recipes.display()))?;
    for stem in stems {
        let name = format!("{stem}.nifepkg");
        std::fs::copy(dir.join(&name), recipes.join(&name))
            .map_err(|e| format!("could not copy {name} to {}: {e}", recipes.display()))?;
    }
    Ok(())
}

/// **The first generation of the programs [`compose`] took**: `blobs` and `rows` in one order, and how
/// the approval answered. Each program's note is read again from the
/// bytes the archive carries, with the reading the approval check used, and [`first_generation`]
/// writes the table.
fn first_generation_of(
    blobs: &[(String, Vec<u8>)],
    rows: &[(String, installed_programs::Digest, usize)],
    answered: Option<installed_programs::Answered<'_>>,
) -> Result<String, String> {
    let carried: Vec<package_archive::Program<'_>> = blobs
        .iter()
        .zip(rows)
        .map(
            |((name, bytes), (_, digest, member))| package_archive::Program {
                name,
                bytes,
                digest: *digest,
                member: *member,
            },
        )
        .collect();
    let grants: Vec<installed_programs::Grant<'_>> = carried
        .iter()
        .flat_map(program_asks::asked_grants)
        .collect();
    let entries: Vec<installed_programs::Entry<'_>> = carried
        .iter()
        .zip(rows)
        .map(|(program, (_, digest, _))| base_row(program.name, *digest))
        .collect();
    first_generation(&entries, &grants, answered.as_ref())
}

/// **A base program's row** (milestone 990 (the base image's first installed-programs table);
/// ruled 2026-11-01 (UTC)): the program's name and digest, the owner's vouch shape, and no
/// pointer. The image already holds a base program's name, so the row claims no bare word and
/// section 229's refusal of base names, which governs installed rows, does not govern it. The
/// pointer is what tells the two apart: an installed row has one, written by the install, and a
/// base row never does. No version and no package are recorded, and the row ties to no
/// system manifest (milestone 976).
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane
/// milestone/990-the-base-images-first-installed-programs-table.
fn base_row(program: &str, digest: installed_programs::Digest) -> installed_programs::Entry<'_> {
    installed_programs::Entry {
        program,
        version: installed_programs::NO_VERSION,
        package: installed_programs::OWNER,
        digest,
        manager: installed_programs::OWNER,
    }
}

/// **Generation 1 of the composed image's installed-programs table** (milestone 990 (the base
/// image's first installed-programs table)): one [`base_row`] per carried program, with the grants
/// its note asks for, written by [`installed_programs::with_entries_granting`], the writer an interactive install
/// calls. `answered` is the image's approval file by name and digest, or `None` when the image names
/// none.
///
/// A grant nobody answered is refused: when a carried program asks for anything and the image
/// names no approval file, no file allowed it, so no table is written. The base asks for nothing
/// today (909's `BUGS`), so this refuses no image built from this tree.
///
/// The rows are the image's own, so no row is refused as taking a name the image carries
/// (`image_carries` answers no), and a base row writes no pointer.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane
/// milestone/990-the-base-images-first-installed-programs-table.
fn first_generation(
    entries: &[installed_programs::Entry<'_>],
    grants: &[installed_programs::Grant<'_>],
    answered: Option<&installed_programs::Answered<'_>>,
) -> Result<String, String> {
    if answered.is_none()
        && let Some(grant) = grants.first()
    {
        let program = entries
            .iter()
            .find(|e| e.digest == grant.digest)
            .map_or("a program", |e| e.program);
        return Err(format!(
            "`{program}` asks for {}, and the image names no approval file to allow it",
            granted_name(&grant.what)
        ));
    }
    // About 110 bytes a row, and a few hundred rows at the most.
    let mut out = vec![0u8; 1 << 20];
    let n = installed_programs::with_entries_granting(
        "",
        || entries.iter().copied(),
        |_| false,
        || grants.iter().copied(),
        answered,
        &mut out,
    )
    .map_err(|refused| format!("the first installed-programs table: {refused:?}"))?;
    out.truncate(n);
    String::from_utf8(out).map_err(|_| "the first installed-programs table is not text".to_string())
}

/// **The launch volume's file in the output directory** (milestone 990): a RedoxFS volume holding
/// generation 1 as `activation/1` and `activation/current` naming it, the store decision 34 makes
/// the image boot into and `jig` install onto.
///
/// Name: provisional, minted 2026-11-01 (UTC) by lane
/// milestone/990-the-base-images-first-installed-programs-table.
const LAUNCH_VOLUME: &str = "launch.img";

/// **How large the launch volume is**, in MiB: the size of the RedoxFS fixture the kernel tests
/// mount. Provisional: nothing yet installs onto a composed image's volume (milestone 990's `BUGS`).
const LAUNCH_VOLUME_MEBIBYTES: &str = "16";

/// **Write the launch volume** to `<out>/launch.img`: stage `activation/1` and `activation/current`
/// in `<out>/launch-tree`, make an empty RedoxFS image with the host tool the swish-check seed uses,
/// and `put` each file into it. `None` after saying what failed.
///
/// `put` rather than `import`, and a fixed date: the volume ships, so two builds of one commit must
/// write the same bytes (milestone 1193 (every shipped artifact builds the same bytes twice)).
/// `import` copies the host's owner, mode, times and directory order into every node, and the
/// clock would date each one. Under `SOURCE_DATE_EPOCH` the tool dates every node and derives the
/// volume's id from that one number; it is the caller's value, or 0 when there is none.
fn write_launch_volume(arch: &str, out: &Path, first_generation: &str) -> Option<PathBuf> {
    let tree = out.join("launch-tree");
    let _ = std::fs::remove_dir_all(&tree);
    let mut current = [0u8; 16];
    let mut name = [0u8; 10];
    let staged = installed_programs::format_current(1, &mut current)
        .map_err(|e| format!("{e:?}"))
        .and_then(|n| {
            let generation = installed_programs::generation_name(1, &mut name);
            let files = [
                (generation, first_generation.as_bytes()),
                (installed_programs::CURRENT, &current[..n]),
            ];
            std::fs::create_dir_all(&tree).map_err(|e| format!("{}: {e}", tree.display()))?;
            files
                .into_iter()
                .map(|(file, bytes)| {
                    let host = tree.join(file);
                    match std::fs::write(&host, bytes) {
                        Ok(()) => Ok((format!("{}/{file}", installed_programs::DIRECTORY), host)),
                        Err(e) => Err(format!("{}: {e}", host.display())),
                    }
                })
                .collect::<Result<Vec<_>, String>>()
        });
    let files = match staged {
        Ok(files) => files,
        Err(complaint) => {
            eprintln!("base-image ({arch}): cannot stage the launch volume: {complaint}");
            return None;
        }
    };
    let volume = out.join(LAUNCH_VOLUME);
    let volume_text = volume.display().to_string();
    let written = redoxfs_host_dated(&["mkfs", &volume_text, LAUNCH_VOLUME_MEBIBYTES])
        && files.iter().all(|(path, host)| {
            redoxfs_host_dated(&["put", &volume_text, path, &host.display().to_string()])
        });
    if !written {
        eprintln!("base-image ({arch}): cannot write the launch volume {volume_text}");
        return None;
    }
    Some(volume)
}

/// `redoxfs_host` with `SOURCE_DATE_EPOCH` set: the caller's, or 0. See [`write_launch_volume`].
fn redoxfs_host_dated(args: &[&str]) -> bool {
    let epoch = std::env::var("SOURCE_DATE_EPOCH").unwrap_or_else(|_| "0".to_string());
    std::process::Command::new("cargo")
        .args([
            "run",
            "--quiet",
            "--manifest-path",
            "tools/redoxfs_host/Cargo.toml",
            "--",
        ])
        .args(args)
        .env("SOURCE_DATE_EPOCH", epoch)
        .status()
        .is_ok_and(|s| s.success())
}

/// **What one carried program's note asks for**, for the composition to check. A program with no
/// note asks for nothing; one whose bytes or note cannot be read refuses the composition and is
/// named, since "unreadable" is not "asks for nothing" (ruled 2026-11-01 (UTC)). The note is read
/// from an ELF of any machine, so an image for another machine than the host's is checked the same.
fn asks_of_carried<'b>(
    program: &package_archive::Program<'b>,
) -> Result<Vec<installed_programs::Granted<'b>>, String> {
    program_asks::checked_asked_grants_of(program)
        .map(Iterator::collect)
        .map_err(|e| {
            format!(
                "program `{}`: its manifest note cannot be read ({e:?}), so what it asks for is \
                 unknown",
                program.name
            )
        })
}

/// **The grants one program asks for that its package's entry in the image's approval file does
/// not allow**, spelled the way a refusal reads them. `asks` is
/// [`program_asks::asked_grants_of`]'s reading of the program's note, the same reading the
/// progenitor's install checks at boot, so the composition and the install cannot disagree on what
/// a program asks (milestone 911 (scripted installs grant only what the owner's approval file
/// allows)'s subset test; milestone 909 (basalt composes the bootable image from its packages) item
/// 3). Errs only when the file cannot answer for `package`.
fn extra_asks(
    path: &Path,
    approval: &approval_file::File<'_>,
    package: &str,
    asks: &[installed_programs::Granted<'_>],
) -> Result<Vec<String>, String> {
    let extras = approval
        .check(package, asks)
        .map_err(|e| format!("{}: {e:?}", path.display()))?;
    Ok(extras.iter().map(granted_name).collect())
}

/// **Refuse the composition when a package asks for a grant the image's approval file does not
/// allow**, naming every extra of the first such package. `extras` holds, per package, what
/// [`extra_asks`] found across all of its programs in the image.
fn check_approval(path: &Path, extras: &BTreeMap<String, BTreeSet<String>>) -> Result<(), String> {
    for (package, named) in extras {
        if !named.is_empty() {
            let named: Vec<&str> = named.iter().map(String::as_str).collect();
            return Err(format!(
                "package `{package}` asks for {}, which the image's approval file ({}) does not \
                 allow",
                named.join(", "),
                path.display()
            ));
        }
    }
    Ok(())
}

/// Name a grant the way a refusal should read it.
fn granted_name(grant: &installed_programs::Granted<'_>) -> String {
    use installed_programs::Granted;
    match grant {
        Granted::Network => "network".to_string(),
        Granted::Service => "service".to_string(),
        Granted::Installer => "the installer endpoint".to_string(),
        Granted::Zone("") => "zone \".\" (the root)".to_string(),
        Granted::Zone(zone) => format!("zone \"{zone}\""),
        Granted::Directory(name, rights) => format!("directory \"{name}\" ({})", rights.spell()),
    }
}

/// **Build every base package the image needs from this tree's own build**, then leave them in
/// `target/packages` with their catalog. `false` after saying what failed.
///
/// The programs' builds come first, because a package is packed from what the tree built:
/// `components` for the native programs, the `std` farm's TLS graph for `jig` and `mdr`, and the
/// RedoxFS server's workspace for the file server and `mkfs`. `test` adds the test image's own
/// packages ([`with_test_programs`]) and the `std_exerciser` build, which the release image does
/// without.
fn build_packages(root: &Path, arch: &str, definition: &Definition, test: bool) -> bool {
    let Ok(triple) = crate::package::triple(arch) else {
        eprintln!("base-image: unknown architecture {arch}");
        return false;
    };
    let Ok(owners) = program_owners(root, test) else {
        eprintln!("base-image: could not read the package definitions");
        return false;
    };
    let mut packages: Vec<String> = definition
        .programs
        .iter()
        .filter_map(|program| owners.get(program).cloned())
        .collect();
    packages.sort();
    packages.dedup();

    // The base is built as one step, so the directory the catalog is written into starts empty:
    // an appended line for a package a previous run left there would read as two builds of it.
    if let Err(e) = crate::package::clear_output(root) {
        eprintln!("base-image: {e}");
        return false;
    }
    if !crate::package::build_base_programs(triple, arch, test) {
        return false;
    }
    for package in packages {
        let packed = if test && package == TEST_PACKAGE {
            match test_package_programs() {
                Ok(programs) => {
                    crate::package::package_members(&package, arch, &definition.version, &programs)
                }
                Err(complaint) => {
                    eprintln!("base-image: {complaint}");
                    return false;
                }
            }
        } else {
            crate::package::package_named(&package, arch, &definition.version)
        };
        if !packed {
            return false;
        }
    }
    // A test image's recipe packages beside the base ones, with their catalog lines, so a builder
    // that composes elsewhere composes from packages alone ([`vouched_recipes`]).
    if test && let Err(complaint) = test_recipe_catalog(root, arch) {
        eprintln!("base-image ({arch}): {complaint}");
        return false;
    }
    true
}

/// **Wrap the composed kernel and archive in `uefi_loader`**: the one file a boot slot holds, as
/// `cargo xtask uefi-image` stages it for the tree's own image, written to `<out>/esp`. A release
/// file is then held to `script/boot-file-size-check`; a debug one is not (it carries DWARF the
/// check refuses), and the run says so. Part 2 of milestone 976 (an OS update is a set of packages
/// that lands through a slot).
fn stage_boot_file(kernel: &Path, archive: &Path, out: &Path, release: bool) -> bool {
    let esp = out.join("esp");
    if !crate::uefi::uefi_stage_archive(
        &kernel.display().to_string(),
        &archive.display().to_string(),
        &esp,
        "the loader, the composed kernel and the composed archive",
        false,
    ) {
        return false;
    }
    if !release {
        eprintln!("base-image: debug profile, so the boot file is not held to the size check");
        return true;
    }
    std::process::Command::new(root_script("boot-file-size-check"))
        .arg("--composed")
        .arg(out)
        .status()
        .is_ok_and(|status| status.success())
}

/// A script under the tree's `script/` directory.
fn root_script(name: &str) -> PathBuf {
    workspace_root().join("script").join(name)
}

/// Where the composed kernel is written, and the copy made there. A release kernel is written
/// stripped of its DWARF and symbol table, as the tree's own release image embeds it.
fn build_kernel(arch: &str, out: &Path) -> Option<PathBuf> {
    let triple = crate::package::triple(arch).ok()?;
    if !crate::cargo_profiled(&["build", "-p", "kernel", "--target", triple]) {
        eprintln!("base-image ({arch}): the kernel build failed");
        return None;
    }
    let built = workspace_root().join(format!("target/{triple}/{}/kernel", crate::profile_dir()));
    let kernel = out.join("kernel");
    if crate::RELEASE.load(std::sync::atomic::Ordering::Relaxed) {
        crate::uefi::strip_kernel(&built, &kernel)?;
        return Some(kernel);
    }
    // Written as new bytes rather than `fs::copy`, which keeps the source's modification time on
    // some hosts: `swish-check --composed` refuses a kernel older than the archive beside it, and
    // a kernel the compose did not relink would otherwise carry its old link time.
    if let Err(e) = std::fs::read(&built).and_then(|bytes| std::fs::write(&kernel, bytes)) {
        eprintln!(
            "base-image ({arch}): could not copy {} to {}: {e}",
            built.display(),
            kernel.display()
        );
        return None;
    }
    Some(kernel)
}

/// The runner script that boots an architecture's kernel, for `--boot`.
fn runner(arch: &str) -> Option<&'static str> {
    match arch {
        "aarch64" => Some(crate::RUNNER),
        "riscv64" => Some("helpers/qemu-runner-riscv64.sh"),
        "x86_64" => Some("helpers/qemu-runner-x86_64.sh"),
        other => {
            eprintln!("base-image: unknown architecture {other}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFINITION: &str = r#"
# what the image carries
version = "0.1.0"
programs = ["progenitor", "swish", "jig"]
"#;

    #[test]
    fn the_image_definition_reads_as_what_it_says() {
        let definition = parse_definition(DEFINITION).unwrap();
        assert_eq!(definition.version, "0.1.0");
        assert_eq!(definition.programs, ["progenitor", "swish", "jig"]);
    }

    #[test]
    fn a_definition_missing_its_parts_is_named() {
        assert_eq!(
            parse_definition("programs = [\"swish\"]").unwrap_err(),
            "no version"
        );
        assert_eq!(
            parse_definition("version = \"0.1.0\"").unwrap_err(),
            "no programs"
        );
        assert_eq!(
            parse_definition("version = \"0.1.0\"\nprograms = []").unwrap_err(),
            "programs is empty; an image carries at least a progenitor"
        );
        assert_eq!(
            parse_definition("version = \"0.1.0\"\nprograms = [\"a\", \"a\"]").unwrap_err(),
            "`a` is listed twice"
        );
        assert_eq!(
            parse_definition("version = \"0.1.0\"\nprograms = [\"a\"]\nmembers = [\"a\"]")
                .unwrap_err(),
            "unknown key members"
        );
    }

    #[test]
    fn the_image_definition_may_name_an_approval_file() {
        let named = parse_definition(
            "version = \"0.1.0\"\nprograms = [\"swish\"]\n\
             approval = \"packages/base-image.approval.toml\"",
        )
        .unwrap();
        assert_eq!(
            named.approval.as_deref(),
            Some("packages/base-image.approval.toml")
        );
        assert_eq!(
            parse_definition("version = \"0.1.0\"\nprograms = [\"swish\"]")
                .unwrap()
                .approval,
            None
        );
        assert_eq!(
            parse_definition("version = \"0.1.0\"\nprograms = [\"swish\"]\napproval = 3")
                .unwrap_err(),
            "approval is a non-empty path"
        );
    }

    /// Two rows of a composed image, one program each from two packages.
    fn two_rows() -> [installed_programs::Entry<'static>; 2] {
        let row = |program, package, byte| installed_programs::Entry {
            program,
            version: "0.1.0",
            package,
            digest: [byte; 32],
            manager: installed_programs::OWNER,
        };
        [row("swish", "swish", 1), row("jig", "jig", 2)]
    }

    /// The lines of `table` that are default pointers, by program.
    fn pointers(table: &str) -> Vec<&str> {
        table
            .lines()
            .filter_map(|l| l.strip_prefix("default "))
            .filter_map(|l| l.split(' ').next())
            .collect()
    }

    #[test]
    fn a_base_row_has_no_pointer_and_an_installed_row_has_one() {
        let rows = two_rows().map(|r| base_row(r.program, r.digest));
        let base = first_generation(&rows, &[], None).unwrap();
        // The base names no bare word: the image already holds its names (section 229).
        assert_eq!(pointers(&base), Vec::<&str>::new());
        for row in &rows {
            assert_eq!(installed_programs::lookup(&base, row.program), Ok(None));
        }
        // An installed program on top of the base gains its pointer, and the base rows stay without.
        let installed = installed_programs::Entry {
            program: "ripgrep",
            version: "14.1.0",
            package: "ripgrep",
            digest: [7; 32],
            manager: installed_programs::OWNER,
        };
        let mut out = vec![0u8; 4096];
        let n = installed_programs::with_entry(&base, &installed, false, &mut out).unwrap();
        let table = std::str::from_utf8(&out[..n]).unwrap();
        assert_eq!(pointers(table), ["ripgrep"]);
        // Every row has a pointer exactly when it is an installed row, not a base one.
        for entry in installed_programs::entries(table).flatten() {
            let installed_row = entry.package != installed_programs::OWNER;
            assert_eq!(
                pointers(table).contains(&entry.program),
                installed_row,
                "{}",
                entry.program
            );
            assert_eq!(
                installed_programs::lookup(table, entry.program)
                    .unwrap()
                    .is_some(),
                installed_row
            );
        }
        // The base rows still vouch by digest.
        for row in &rows {
            assert!(
                installed_programs::lookup_digest(table, &row.digest)
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn a_test_image_is_answered_by_an_approval_that_lets_only_the_fixtures_ask_for_the_network() {
        let owners = [
            "swish".to_string(),
            "fixtures".to_string(),
            "swish".to_string(),
        ];
        let text = test_approval_text(owners.iter());
        let file = approval_file::File::parse(&text).unwrap();
        let path = Path::new("test");
        let network = [installed_programs::Granted::Network];
        assert!(
            extra_asks(path, &file, "fixtures", &network)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            extra_asks(path, &file, "swish", &network).unwrap(),
            ["network"]
        );
    }

    /// An ELF64 image for `machine` with one `PT_NOTE` holding `note`, which is all the note
    /// reader needs: no loadable segment, as the composer never runs it.
    fn image_with_note(machine: u16, note: &[u8]) -> Vec<u8> {
        let mut v = vec![0u8; 64 + 56];
        v[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        v[4] = 2;
        v[5] = 1;
        v[6] = 1;
        v[16..18].copy_from_slice(&2u16.to_le_bytes());
        v[18..20].copy_from_slice(&machine.to_le_bytes());
        v[32..40].copy_from_slice(&64u64.to_le_bytes());
        v[54..56].copy_from_slice(&56u16.to_le_bytes());
        v[56..58].copy_from_slice(&1u16.to_le_bytes());
        v[64..68].copy_from_slice(&4u32.to_le_bytes());
        v[72..80].copy_from_slice(&120u64.to_le_bytes());
        v[96..104].copy_from_slice(&(note.len() as u64).to_le_bytes());
        v[112..120].copy_from_slice(&4u64.to_le_bytes());
        v.extend_from_slice(note);
        v
    }

    /// A machine that is not the host's, so the parser that checks the machine refuses it.
    fn foreign_machine() -> u16 {
        if cfg!(target_arch = "aarch64") {
            0x3e
        } else {
            0xb7
        }
    }

    fn network_note() -> Vec<u8> {
        let manifest = grant_contract::Manifest {
            network: true,
            ..program_table::Program::Uptime.manifest()
        };
        capability_manifest_note::Note::of(&manifest).0.to_vec()
    }

    fn carried<'b>(name: &'b str, bytes: &'b [u8]) -> package_archive::Program<'b> {
        package_archive::Program {
            name,
            bytes,
            digest: [3; 32],
            member: 0,
        }
    }

    #[test]
    fn a_foreign_machines_program_asking_past_the_approval_is_refused_on_any_host() {
        let bytes = image_with_note(foreign_machine(), &network_note());
        let program = carried("seeker", &bytes);
        let asks = asks_of_carried(&program).unwrap();
        assert_eq!(asks, [installed_programs::Granted::Network]);
        let nothing = approval_file::File::parse(
            "approval = \"test\"\n\n[package.core-tools]\nupdate = false\nremove = false\n",
        )
        .unwrap();
        let extras = extra_asks(Path::new("approval.toml"), &nothing, "core-tools", &asks).unwrap();
        assert_eq!(extras, ["network"]);
    }

    #[test]
    fn a_program_with_a_malformed_note_is_refused_naming_it() {
        let mut note = network_note();
        note.truncate(note.len() - 8);
        let bytes = image_with_note(foreign_machine(), &note);
        let refusal = asks_of_carried(&carried("seeker", &bytes)).unwrap_err();
        assert!(refusal.contains("seeker"), "{refusal}");
        let refusal = asks_of_carried(&carried("plain", b"not an elf")).unwrap_err();
        assert!(refusal.contains("plain"), "{refusal}");
    }

    #[test]
    fn a_program_with_no_note_asks_for_nothing() {
        let bytes = image_with_note(foreign_machine(), &[]);
        assert_eq!(asks_of_carried(&carried("bare", &bytes)).unwrap(), []);
    }

    #[test]
    fn the_first_generation_vouches_for_every_carried_program() {
        let rows = two_rows().map(|r| base_row(r.program, r.digest));
        let table = first_generation(&rows, &[], None).unwrap();
        for row in &rows {
            let found = installed_programs::lookup_digest(&table, &row.digest)
                .unwrap()
                .unwrap();
            assert_eq!(
                (found.program, found.version, found.package, found.manager),
                (
                    row.program,
                    installed_programs::NO_VERSION,
                    installed_programs::OWNER,
                    installed_programs::OWNER
                )
            );
        }
        // No approval file answered it, so the generation records no answer.
        assert_eq!(installed_programs::answered(&table), Ok(None));
    }

    #[test]
    fn the_first_generation_names_the_approval_that_answered_it() {
        let rows = two_rows();
        let grants = [installed_programs::Grant {
            digest: [2; 32],
            what: installed_programs::Granted::Network,
        }];
        let answered = installed_programs::Answered::Approval("base-image", [9; 32]);
        let table = first_generation(&rows, &grants, Some(&answered)).unwrap();
        assert_eq!(installed_programs::answered(&table), Ok(Some(answered)));
        assert_eq!(
            installed_programs::network_granted(&table, &[2; 32]),
            Ok(true)
        );
        assert_eq!(
            installed_programs::network_granted(&table, &[1; 32]),
            Ok(false)
        );
    }

    #[test]
    fn a_grant_no_approval_file_answered_is_refused() {
        let rows = two_rows();
        let grants = [installed_programs::Grant {
            digest: [2; 32],
            what: installed_programs::Granted::Network,
        }];
        assert_eq!(
            first_generation(&rows, &grants, None),
            Err("`jig` asks for network, and the image names no approval file to allow it".into())
        );
    }

    #[test]
    fn a_package_asking_past_its_entry_is_refused() {
        use installed_programs::Granted;
        let path = Path::new("approval.toml");
        let asks = [Granted::Network, Granted::Zone("example.net")];
        let nothing = approval_file::File::parse(
            "approval = \"test\"\n\n[package.core-tools]\nupdate = false\nremove = false\n",
        )
        .unwrap();
        let extras = BTreeMap::from([(
            "core-tools".to_string(),
            extra_asks(path, &nothing, "core-tools", &asks)
                .unwrap()
                .into_iter()
                .collect::<BTreeSet<_>>(),
        )]);
        let refusal = check_approval(path, &extras).unwrap_err();
        assert!(
            refusal.contains("package `core-tools` asks for"),
            "{refusal}"
        );
        assert!(refusal.contains("network"), "{refusal}");
        assert!(refusal.contains("zone \"example.net\""), "{refusal}");

        let allowed = approval_file::File::parse(
            "approval = \"test\"\n\n[package.core-tools]\n\
             network = true\nzones = [\"example.net\"]\nupdate = false\nremove = false\n",
        )
        .unwrap();
        let none = extra_asks(path, &allowed, "core-tools", &asks).unwrap();
        assert!(none.is_empty(), "{none:?}");
        let extras = BTreeMap::from([("core-tools".to_string(), BTreeSet::new())]);
        assert_eq!(check_approval(path, &extras), Ok(()));
    }

    #[test]
    fn the_base_images_approval_file_parses() {
        // The first cut lives in the tree, so it is held to the grammar it will be read with. It is
        // not yet wired into `packages/base-image.toml`, so this is the only reader it has.
        let path = workspace_root().join("packages/base-image.approval.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let file = approval_file::File::parse(&text).unwrap();
        assert_eq!(file.name(), "base-image");
        assert!(file.entry("jig").is_some(), "jig is a base package");
        let definition = read_definition(&workspace_root()).unwrap();
        let owners = program_owners(&workspace_root(), false).unwrap();
        for program in &definition.programs {
            let package = owners.get(program).unwrap();
            assert!(
                file.entry(package).is_some(),
                "every base package needs an entry: {package} (for {program})"
            );
        }
    }

    #[test]
    fn the_base_image_carries_every_program_the_install_path_enters() {
        // `kernel/src/user/install_service.rs` enters these by name on a stick's install and on
        // every boot a chooser started (the trial boot's confirmation). A composed image missing
        // one installs nothing or confirms nothing, and the second fails silently: the update
        // boots, then rolls back once its tries run out (milestone 976 (an OS update is a set of packages that
        // lands through a slot)).
        let source =
            std::fs::read_to_string(workspace_root().join("kernel/src/user/install_service.rs"))
                .unwrap();
        let named: BTreeSet<&str> = source
            .split("program(\"")
            .skip(1)
            .filter_map(|rest| rest.split_once("\")").map(|(name, _)| name))
            .collect();
        assert!(
            named.contains("system_installer"),
            "the install path no longer names system_installer; update this test's reading"
        );
        let definition = read_definition(&workspace_root()).unwrap();
        for program in named {
            assert!(
                definition.programs.iter().any(|p| p == program),
                "packages/base-image.toml must carry `{program}`, which the kernel's install \
                 path enters by name"
            );
        }
    }

    fn composed_of(packages: &[(&str, &str)], progenitor: &str) -> Composed {
        Composed {
            blobs: Vec::new(),
            catalog: String::new(),
            packages: packages
                .iter()
                .map(|(stem, digest)| (stem.to_string(), digest.to_string()))
                .collect(),
            progenitor: progenitor.to_string(),
            first_generation: String::new(),
            recipes: Vec::new(),
        }
    }

    #[test]
    fn the_system_manifest_lists_each_package_and_the_progenitors() {
        let init = format!("sha256:{}", "1".repeat(64));
        let shell = format!("sha256:{}", "2".repeat(64));
        let composed = composed_of(
            &[("shell-0.1.0-x86_64", &shell), ("init-0.1.0-x86_64", &init)],
            "init-0.1.0-x86_64",
        );
        assert_eq!(
            system_manifest_text(&composed).unwrap(),
            format!(
                "version 1\nprogenitor init-0.1.0-x86_64\ninit-0.1.0-x86_64 {init}\nshell-0.1.0-x86_64 {shell}\n"
            )
        );
    }

    #[test]
    fn the_system_manifest_refuses_a_missing_progenitor_and_a_bad_digest() {
        let init = format!("sha256:{}", "1".repeat(64));
        let composed = composed_of(&[("init-0.1.0-x86_64", &init)], "absent-0.1.0-x86_64");
        assert_eq!(
            system_manifest_text(&composed).unwrap_err(),
            "system manifest: the progenitor `absent-0.1.0-x86_64` is not among the packages"
        );
        let composed = composed_of(&[("init-0.1.0-x86_64", "sha256:zz")], "init-0.1.0-x86_64");
        assert!(
            system_manifest_text(&composed)
                .unwrap_err()
                .starts_with("init-0.1.0-x86_64: digest sha256:zz is unreadable")
        );
    }

    #[test]
    fn the_arguments_read_as_flags_and_a_bare_architecture() {
        assert_eq!(
            parse_arguments(vec!["aarch64".into(), "--boot".into()]).unwrap(),
            Arguments {
                arch: Some("aarch64".into()),
                boot: true,
                ..Arguments::default()
            }
        );
        assert_eq!(
            parse_arguments(vec![
                "riscv64".into(),
                "--from".into(),
                "/tmp/p".into(),
                "--catalog".into(),
                "/tmp/i".into(),
                "--out".into(),
                "/tmp/o".into(),
            ])
            .unwrap(),
            Arguments {
                arch: Some("riscv64".into()),
                from: Some("/tmp/p".into()),
                catalog: Some("/tmp/i".into()),
                out: Some("/tmp/o".into()),
                boot: false,
                release: false,
                test: false,
            }
        );
        assert_eq!(
            parse_arguments(vec!["--from".into()]).unwrap_err(),
            "--from needs a value"
        );
        assert_eq!(
            parse_arguments(vec!["aarch64".into(), "--nonsense".into()]).unwrap_err(),
            "unknown argument --nonsense"
        );
    }

    #[test]
    fn base_packages_arguments_read_as_an_architecture_and_a_test_flag() {
        assert_eq!(
            parse_base_packages_arguments(vec!["aarch64".into()]).unwrap(),
            ("aarch64".into(), false)
        );
        assert_eq!(
            parse_base_packages_arguments(vec!["x86_64".into(), "--test".into()]).unwrap(),
            ("x86_64".into(), true)
        );
        assert_eq!(
            parse_base_packages_arguments(vec!["--test".into(), "riscv64".into()]).unwrap(),
            ("riscv64".into(), true)
        );
        assert_eq!(
            parse_base_packages_arguments(vec![]).unwrap_err(),
            "no architecture"
        );
        assert_eq!(
            parse_base_packages_arguments(vec!["aarch64".into(), "--from".into()]).unwrap_err(),
            "unknown argument --from"
        );
        assert_eq!(
            parse_base_packages_arguments(vec!["aarch64".into(), "riscv64".into()]).unwrap_err(),
            "one architecture only, not also riscv64"
        );
    }

    #[test]
    fn a_test_definition_carries_the_fixtures_package() {
        // `base-packages --test` and `base-image --test` ask for one set, so both read it here.
        let definition = parse_definition(DEFINITION).unwrap();
        assert_eq!(
            with_test_programs(definition.clone(), false).unwrap(),
            definition
        );
        let test = with_test_programs(definition, true).unwrap();
        assert!(test.programs.iter().any(|p| p == "progenitor"));
        assert!(test.programs.iter().any(|p| p == "kernel_test_subject"));
        // The shell's check types at these, so a composed test image must carry them too
        // (`swish-check --composed`): a tree program the base definition leaves out, and the
        // `std` program the `fixtures` package carries.
        assert!(test.programs.iter().any(|p| p == "least_authority_demo"));
        assert!(test.programs.iter().any(|p| p == "std_exerciser"));
        let mut unique = test.programs.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(
            unique.len(),
            test.programs.len(),
            "a test program is listed twice"
        );
    }

    #[test]
    fn a_program_two_packages_claim_is_refused() {
        // The tree's own definitions: every claimed program has one owner. This is the invariant
        // the image depends on, checked here so a split that duplicates one fails in milliseconds.
        let owners = program_owners(&workspace_root(), false).unwrap();
        assert!(owners.contains_key("progenitor"));
        assert!(owners.contains_key("jig"));
        // A test image adds the fixtures package's programs, which no definition lists.
        assert!(!owners.contains_key("kernel_test_subject"));
        let test = program_owners(&workspace_root(), true).unwrap();
        assert_eq!(
            test.get("kernel_test_subject").map(String::as_str),
            Some("fixtures")
        );
    }

    /// A directory laid out as `base-image x86_64` leaves it, with a boot file of `efi_bytes`.
    /// The kernel and archive are small text files: the script's `.debug_` probe finds nothing in
    /// bytes `llvm-objdump` cannot read, which leaves the size as the only thing under test.
    fn size_check_directory(name: &str, efi_bytes: u64) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nife-{name}-{}", std::process::id()));
        let boot = dir.join("esp/EFI/BOOT");
        std::fs::create_dir_all(&boot).unwrap();
        std::fs::File::create(boot.join("BOOTX64.EFI"))
            .unwrap()
            .set_len(efi_bytes)
            .unwrap();
        std::fs::write(dir.join("kernel"), "kernel").unwrap();
        std::fs::write(dir.join("initrd.img"), "archive").unwrap();
        dir
    }

    fn size_check(dir: &Path) -> (bool, String) {
        let output = std::process::Command::new(root_script("boot-file-size-check"))
            .arg("--composed")
            .arg(dir)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr);
        (output.status.success(), text)
    }

    #[test]
    fn the_composed_boot_file_is_held_to_the_size_check() {
        let small = size_check_directory("composed-small", 1 << 20);
        let (passed, text) = size_check(&small);
        assert!(passed, "a 1 MiB boot file passes: {text}");
        assert!(text.contains("boot-file-size-check: PASS"), "{text}");

        let large = size_check_directory("composed-large", 17 << 20);
        let (passed, text) = size_check(&large);
        assert!(!passed, "a 17 MiB boot file is over the budget: {text}");
        assert!(text.contains("over the"), "{text}");

        let missing =
            std::env::temp_dir().join(format!("nife-composed-none-{}", std::process::id()));
        let (passed, text) = size_check(&missing);
        assert!(!passed && text.contains("is missing"), "{text}");
        for dir in [small, large] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Write a one-member package `name` 0.1.0 for aarch64 into `dir`, returning its stem.
    fn write_test_package(dir: &Path, name: &str, bytes: &[u8]) -> String {
        let members: [(&str, &[u8]); 1] = [(name, bytes)];
        let attributes = package_archive::Attributes {
            name,
            version: "0.1.0",
            architecture: "aarch64",
        };
        let mut file = vec![0u8; package_archive::package_size(&members)];
        package_archive::write_package(&attributes, &members, &mut file).unwrap();
        let stem = format!("{name}-0.1.0-aarch64");
        std::fs::write(dir.join(format!("{stem}.nifepkg")), &file).unwrap();
        stem
    }

    #[test]
    fn a_composed_test_image_vouches_only_for_recipe_packages_it_was_handed() {
        let dir = std::env::temp_dir().join(format!("nife-909-recipes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dialer = write_test_package(&dir, "dialer", b"dialer");
        let greeting = write_test_package(&dir, "greeting", b"greeting");
        let archives = read_archives(&dir).unwrap();
        let digest = |stem: &str| {
            archives
                .values()
                .flatten()
                .find(|(found, _)| found == stem)
                .map(|(_, archive)| archive.digest.clone())
                .unwrap()
        };
        let catalog_text = format!(
            "{dialer} {}\n{greeting} {}\n",
            digest(&dialer),
            digest(&greeting)
        );
        let catalog = parse_catalog(&catalog_text).unwrap();
        let path = dir.join("catalog");
        let stems = [dialer.clone(), greeting.clone()];

        // Each stem's line, at the digest of the file the composer was handed.
        let lines = vouched_recipes("aarch64", &dir, &path, &catalog, &archives, &stems).unwrap();
        assert_eq!(lines, catalog_text);

        // A recipe whose package was not handed over is refused, naming the build that packs it.
        let missing = ["uptime-0.1.0-aarch64".to_string()];
        let refused =
            vouched_recipes("aarch64", &dir, &path, &catalog, &archives, &missing).unwrap_err();
        assert!(
            refused.contains("holds no `uptime-0.1.0-aarch64.nifepkg`")
                && refused.contains("base-packages aarch64 --test"),
            "{refused}"
        );

        // A package the catalog does not list, or lists at another digest, is refused.
        let only_dialer = parse_catalog(&format!("{dialer} {}\n", digest(&dialer))).unwrap();
        let refused =
            vouched_recipes("aarch64", &dir, &path, &only_dialer, &archives, &stems).unwrap_err();
        assert!(
            refused.contains("lists no `greeting-0.1.0-aarch64`"),
            "{refused}"
        );
        let other = parse_catalog(&format!(
            "{dialer} {}\n{greeting} {}\n",
            digest(&dialer),
            digest(&dialer)
        ))
        .unwrap();
        let refused =
            vouched_recipes("aarch64", &dir, &path, &other, &archives, &stems).unwrap_err();
        assert!(
            refused.starts_with("greeting-0.1.0-aarch64: the catalog records"),
            "{refused}"
        );

        // The copies beside the image are exactly the vouched packages, and a release image
        // leaves none behind.
        let out = dir.join("out");
        std::fs::create_dir_all(out.join(RECIPES)).unwrap();
        std::fs::write(out.join(RECIPES).join("stale.nifepkg"), b"stale").unwrap();
        write_recipe_packages(&dir, &out, &stems).unwrap();
        let mut copied: Vec<String> = std::fs::read_dir(out.join(RECIPES))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        copied.sort();
        assert_eq!(
            copied,
            [format!("{dialer}.nifepkg"), format!("{greeting}.nifepkg")]
        );
        write_recipe_packages(&dir, &out, &[]).unwrap();
        assert!(!out.join(RECIPES).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_architecture_has_the_run_by_path_recipes() {
        for arch in ["aarch64", "riscv64", "x86_64"] {
            let stems = crate::package::recipe_stems(&workspace_root(), arch).unwrap();
            for name in [crate::disk::RUN_BY_PATH, crate::disk::RUN_BY_PATH_STD] {
                let stem = format!("{name}-0.1.0-{arch}");
                assert!(stems.contains(&stem), "no recipe makes {stem}");
            }
        }
    }

    #[test]
    fn release_is_a_flag_of_the_composer() {
        let parsed = parse_arguments(vec!["x86_64".into(), "--release".into()]).unwrap();
        assert!(parsed.release);
        assert!(!parse_arguments(vec!["x86_64".into()]).unwrap().release);
    }
}
