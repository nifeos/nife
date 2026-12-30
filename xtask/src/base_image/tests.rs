//! The tests of `base_image`, apart so the module stays under the file-length ceiling.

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
        parse_definition("version = \"0.1.0\"\nprograms = [\"a\"]\nmembers = [\"a\"]").unwrap_err(),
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
        parse_definition("version = \"0.1.0\"\nprograms = [\"swish\"]\napproval = 3").unwrap_err(),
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
    let base = first_generation(&rows, None).unwrap();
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
    let manifest = moho_abi::grant::Manifest {
        network: true,
        ..program_table::Program::Uptime.manifest()
    };
    moho_abi::capability_manifest_note::Note::of(&manifest)
        .0
        .to_vec()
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
    let table = first_generation(&rows, None).unwrap();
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
    let answered = installed_programs::Answered::Approval("base-image", [9; 32]);
    let table = first_generation(&rows, Some(&answered)).unwrap();
    assert_eq!(installed_programs::answered(&table), Ok(Some(answered)));
    assert!(!table.contains("grant"), "no grant line: {table}");
}

#[test]
fn a_first_generation_with_a_foreign_programs_unanswered_ask_is_refused_on_any_host() {
    let bytes = image_with_note(foreign_machine(), &network_note());
    let blobs = [("seeker".to_string(), bytes)];
    let rows = [("core-tools".to_string(), [3u8; 32], 0)];
    let refusal = first_generation_of(&blobs, &rows, None).unwrap_err();
    assert_eq!(
        refusal,
        "`seeker` asks for network, and the image names no approval file to allow it"
    );
}

#[test]
fn a_first_generation_with_an_unreadable_note_is_refused_naming_the_program() {
    let blobs = [("seeker".to_string(), b"not an elf".to_vec())];
    let rows = [("core-tools".to_string(), [3u8; 32], 0)];
    let refusal = first_generation_of(&blobs, &rows, None).unwrap_err();
    assert!(
        refusal.contains("program `seeker`: its manifest note cannot be read"),
        "{refusal}"
    );
}

#[test]
fn a_grant_no_approval_file_answered_is_refused() {
    use installed_programs::Granted;
    let asked = || [("jig", Granted::Network)].into_iter();
    assert_eq!(
        refuse_unanswered_asks(asked(), None),
        Err("`jig` asks for network, and the image names no approval file to allow it".into())
    );
    let answered = installed_programs::Answered::Approval("base-image", [9; 32]);
    assert_eq!(refuse_unanswered_asks(asked(), Some(&answered)), Ok(()));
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
fn the_launch_volumes_seed_follows_what_the_image_holds() {
    let init = format!("sha256:{}", "1".repeat(64));
    let other = format!("sha256:{}", "2".repeat(64));
    let image = |digest: &str, generation: &str| Composed {
        first_generation: generation.to_string(),
        ..composed_of(&[("init-0.1.0-x86_64", digest)], "init-0.1.0-x86_64")
    };
    let seed = |arch: &str, composed: &Composed| launch_volume_seed(arch, composed).unwrap();
    let base = seed("x86_64", &image(&init, "one"));
    assert_eq!(base, seed("x86_64", &image(&init, "one")));
    assert_eq!(base.len(), 64);
    assert!(base.bytes().all(|b| b.is_ascii_hexdigit()), "{base}");
    assert_ne!(base, seed("aarch64", &image(&init, "one")), "architecture");
    assert_ne!(
        base,
        seed("x86_64", &image(&other, "one")),
        "package digest"
    );
    assert_ne!(base, seed("x86_64", &image(&init, "two")), "generation");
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
        ("aarch64".into(), false, false)
    );
    assert_eq!(
        parse_base_packages_arguments(vec!["x86_64".into(), "--test".into()]).unwrap(),
        ("x86_64".into(), true, false)
    );
    assert_eq!(
        parse_base_packages_arguments(vec!["--test".into(), "riscv64".into()]).unwrap(),
        ("riscv64".into(), true, false)
    );
    assert_eq!(
        parse_base_packages_arguments(vec!["x86_64".into(), "--release".into()]).unwrap(),
        ("x86_64".into(), false, true)
    );
    assert_eq!(
        parse_base_packages_arguments(vec!["x86_64".into(), "--test".into(), "--release".into()])
            .unwrap(),
        ("x86_64".into(), true, true)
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

    let missing = std::env::temp_dir().join(format!("nife-composed-none-{}", std::process::id()));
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
    let refused = vouched_recipes("aarch64", &dir, &path, &other, &archives, &stems).unwrap_err();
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

/// A clean temporary directory for one test, creating it if missing.
fn test_directory(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nife-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Write a multi-member package `name` for `version` and `architecture` into `dir`, returning its
/// stem.
fn write_multi_member_package(
    dir: &Path,
    name: &str,
    version: &str,
    architecture: &str,
    members: &[(&str, &[u8])],
) -> String {
    let attributes = package_archive::Attributes {
        name,
        version,
        architecture,
    };
    std::fs::create_dir_all(dir).unwrap();
    let mut file = vec![0u8; package_archive::package_size(members)];
    package_archive::write_package(&attributes, members, &mut file).unwrap();
    let stem = format!("{name}-{version}-{architecture}");
    std::fs::write(dir.join(format!("{stem}.nifepkg")), &file).unwrap();
    stem
}

/// A catalog line for the package `stem` in `dir`, with the file's SHA-256.
fn catalog_line(dir: &Path, stem: &str) -> String {
    let bytes = std::fs::read(dir.join(format!("{stem}.nifepkg"))).unwrap();
    let digest = crate::package::digest_label(&package_archive::sha256(&bytes));
    format!("{stem} {digest}\n")
}

/// Boot bytes holding `kernel` and `archive` each as one contiguous run, with padding around them.
fn boot_bytes_carrying(kernel: &[u8], archive: &[u8]) -> Vec<u8> {
    let mut boot = vec![0x11u8; 16];
    boot.extend_from_slice(kernel);
    boot.extend_from_slice(&[0x22u8; 16]);
    boot.extend_from_slice(archive);
    boot.extend_from_slice(&[0x33u8; 16]);
    boot
}

#[test]
fn a_kernel_package_is_taken_from_the_directory_with_its_boot_file_on_x86_64() {
    let dir = test_directory("5441-kernel-taken");
    let definition = parse_definition(DEFINITION).unwrap();
    let (kernel, archive) = sealed_pair::test_support::matched_pair();
    let boot = boot_bytes_carrying(&kernel, &archive);

    let packages = dir.join("packages");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let archive_path = out.join("initrd.img");
    std::fs::write(&archive_path, &archive).unwrap();
    let stem = write_multi_member_package(
        &packages,
        "kernel",
        "0.1.0",
        "x86_64",
        &[
            ("bin/kernel", &kernel),
            ("BOOTX64.EFI", &boot),
            ("doc/LICENSE-MIT", b"license"),
        ],
    );
    let catalog = packages.join("catalog");
    std::fs::write(&catalog, catalog_line(&packages, &stem)).unwrap();
    place_kernel(
        "x86_64",
        &packages,
        &catalog,
        &definition,
        &out,
        &archive_path,
    )
    .unwrap();
    assert_eq!(std::fs::read(out.join("kernel")).unwrap(), kernel);
    assert_eq!(
        std::fs::read(out.join("esp/EFI/BOOT/BOOTX64.EFI")).unwrap(),
        boot
    );

    let packages = dir.join("packages-aarch64");
    let out = dir.join("out-aarch64");
    std::fs::create_dir_all(&out).unwrap();
    let archive_path = out.join("initrd.img");
    std::fs::write(&archive_path, &archive).unwrap();
    let stem = write_multi_member_package(
        &packages,
        "kernel",
        "0.1.0",
        "aarch64",
        &[("bin/kernel", &kernel), ("doc/LICENSE-MIT", b"license")],
    );
    let catalog = packages.join("catalog");
    std::fs::write(&catalog, catalog_line(&packages, &stem)).unwrap();
    place_kernel(
        "aarch64",
        &packages,
        &catalog,
        &definition,
        &out,
        &archive_path,
    )
    .unwrap();
    assert_eq!(std::fs::read(out.join("kernel")).unwrap(), kernel);
    assert!(!out.join("esp").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_directory_without_a_kernel_package_is_refused() {
    let dir = test_directory("5441-no-kernel");
    let definition = parse_definition(DEFINITION).unwrap();
    let packages = dir.join("packages");
    let out = dir.join("out");
    std::fs::create_dir_all(&packages).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let catalog = packages.join("catalog");
    std::fs::write(&catalog, "").unwrap();
    let archive_path = out.join("initrd.img");
    std::fs::write(&archive_path, b"archive").unwrap();
    let refusal = place_kernel(
        "x86_64",
        &packages,
        &catalog,
        &definition,
        &out,
        &archive_path,
    )
    .unwrap_err();
    assert!(
        refusal.contains("no archive for package `kernel`"),
        "{refusal}"
    );
    assert!(!out.join("kernel").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_kernel_packages_digest_is_checked_against_the_catalog() {
    let dir = test_directory("5441-kernel-catalog");
    let definition = parse_definition(DEFINITION).unwrap();
    let packages = dir.join("packages");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (kernel, archive) = sealed_pair::test_support::matched_pair();
    let archive_path = out.join("initrd.img");
    std::fs::write(&archive_path, &archive).unwrap();
    let stem = write_multi_member_package(
        &packages,
        "kernel",
        "0.1.0",
        "aarch64",
        &[("bin/kernel", &kernel)],
    );
    // The directory's own catalog vouches for the package; the one handed with `--catalog` does
    // not.
    std::fs::write(packages.join("catalog"), catalog_line(&packages, &stem)).unwrap();
    let outside = dir.join("catalog");
    std::fs::write(&outside, "").unwrap();
    let refusal = place_kernel(
        "aarch64",
        &packages,
        &outside,
        &definition,
        &out,
        &archive_path,
    )
    .unwrap_err();
    assert!(refusal.contains("lists no"), "{refusal}");
    assert!(!out.join("kernel").exists());

    let other = format!("sha256:{}", "0".repeat(64));
    std::fs::write(&outside, format!("{stem} {other}\n")).unwrap();
    let refusal = place_kernel(
        "aarch64",
        &packages,
        &outside,
        &definition,
        &out,
        &archive_path,
    )
    .unwrap_err();
    assert!(refusal.contains("the catalog records"), "{refusal}");
    assert!(!out.join("kernel").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_x86_64_kernel_package_must_carry_the_boot_file() {
    let dir = test_directory("5441-no-boot");
    let definition = parse_definition(DEFINITION).unwrap();
    let packages = dir.join("packages");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (kernel, archive) = sealed_pair::test_support::matched_pair();
    let archive_path = out.join("initrd.img");
    std::fs::write(&archive_path, &archive).unwrap();
    let stem = write_multi_member_package(
        &packages,
        "kernel",
        "0.1.0",
        "x86_64",
        &[("bin/kernel", &kernel)],
    );
    let catalog = packages.join("catalog");
    std::fs::write(&catalog, catalog_line(&packages, &stem)).unwrap();
    let refusal = place_kernel(
        "x86_64",
        &packages,
        &catalog,
        &definition,
        &out,
        &archive_path,
    )
    .unwrap_err();
    assert!(
        refusal.contains("carries no `BOOTX64.EFI` member"),
        "{refusal}"
    );
    assert!(!out.join("kernel").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_kernel_package_without_its_kernel_member_is_refused() {
    let dir = test_directory("5441-no-kernel-member");
    let definition = parse_definition(DEFINITION).unwrap();
    let packages = dir.join("packages");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (kernel, archive) = sealed_pair::test_support::matched_pair();
    let boot = boot_bytes_carrying(&kernel, &archive);
    let archive_path = out.join("initrd.img");
    std::fs::write(&archive_path, &archive).unwrap();
    let stem = write_multi_member_package(
        &packages,
        "kernel",
        "0.1.0",
        "x86_64",
        &[("BOOTX64.EFI", &boot)],
    );
    let catalog = packages.join("catalog");
    std::fs::write(&catalog, catalog_line(&packages, &stem)).unwrap();
    let refusal = place_kernel(
        "x86_64",
        &packages,
        &catalog,
        &definition,
        &out,
        &archive_path,
    )
    .unwrap_err();
    assert!(
        refusal.contains("carries no `bin/kernel` member"),
        "{refusal}"
    );
    assert!(!out.join("kernel").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_kernel_built_for_another_archive_is_refused() {
    let dir = test_directory("5441-other-archive");
    let definition = parse_definition(DEFINITION).unwrap();
    let packages = dir.join("packages");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (kernel, _) = sealed_pair::test_support::matched_pair();
    let (_, other_archive) = sealed_pair::test_support::other_pair();
    let archive_path = out.join("initrd.img");
    std::fs::write(&archive_path, &other_archive).unwrap();
    let stem = write_multi_member_package(
        &packages,
        "kernel",
        "0.1.0",
        "aarch64",
        &[("bin/kernel", &kernel)],
    );
    let catalog = packages.join("catalog");
    std::fs::write(&catalog, catalog_line(&packages, &stem)).unwrap();
    let refusal = place_kernel(
        "aarch64",
        &packages,
        &catalog,
        &definition,
        &out,
        &archive_path,
    )
    .unwrap_err();
    assert!(refusal.contains("was not built against"), "{refusal}");
    assert!(!out.join("kernel").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bench_kernel_is_refused_in_a_kernel_package() {
    let dir = test_directory("5441-bench-kernel");
    let definition = parse_definition(DEFINITION).unwrap();
    let packages = dir.join("packages");
    let out = dir.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (mut kernel, archive) = sealed_pair::test_support::matched_pair();
    kernel.extend_from_slice(
        machine_discovery::unconfined_direct_memory_access::BENCH_BUILD_MARKER.as_bytes(),
    );
    let archive_path = out.join("initrd.img");
    std::fs::write(&archive_path, &archive).unwrap();
    let stem = write_multi_member_package(
        &packages,
        "kernel",
        "0.1.0",
        "aarch64",
        &[("bin/kernel", &kernel)],
    );
    let catalog = packages.join("catalog");
    std::fs::write(&catalog, catalog_line(&packages, &stem)).unwrap();
    let refusal = place_kernel(
        "aarch64",
        &packages,
        &catalog,
        &definition,
        &out,
        &archive_path,
    )
    .unwrap_err();
    assert!(refusal.contains("bench build"), "{refusal}");
    assert!(!out.join("kernel").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_boot_file_for_another_kernel_or_archive_is_refused() {
    let dir = test_directory("5441-other-boot");
    let definition = parse_definition(DEFINITION).unwrap();
    let (kernel, archive) = sealed_pair::test_support::matched_pair();
    for (case, boot) in [
        ("no-archive", {
            let mut boot = vec![0x11u8; 16];
            boot.extend_from_slice(&kernel);
            boot
        }),
        ("no-kernel", {
            let mut boot = vec![0x11u8; 16];
            boot.extend_from_slice(&archive);
            boot
        }),
    ] {
        let packages = dir.join(format!("packages-{case}"));
        let out = dir.join(format!("out-{case}"));
        std::fs::create_dir_all(&out).unwrap();
        let archive_path = out.join("initrd.img");
        std::fs::write(&archive_path, &archive).unwrap();
        let stem = write_multi_member_package(
            &packages,
            "kernel",
            "0.1.0",
            "x86_64",
            &[("bin/kernel", &kernel), ("BOOTX64.EFI", &boot)],
        );
        let catalog = packages.join("catalog");
        std::fs::write(&catalog, catalog_line(&packages, &stem)).unwrap();
        let refusal = place_kernel(
            "x86_64",
            &packages,
            &catalog,
            &definition,
            &out,
            &archive_path,
        )
        .unwrap_err();
        assert!(refusal.contains(&stem), "{refusal}");
        assert!(refusal.contains("BOOTX64.EFI"), "{refusal}");
        assert!(!out.join("kernel").exists());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_image_definition_does_not_list_the_kernel() {
    let definition = read_definition(&workspace_root()).unwrap();
    assert!(!definition.programs.iter().any(|p| p == "kernel"));
    let owners = program_owners(&workspace_root(), false).unwrap();
    assert_eq!(owners.get("kernel").map(String::as_str), Some("kernel"));
}
