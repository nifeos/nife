use super::*;

const OLD_REVISION: &str = "f03d95da695d4975b698ace8ad7211b576d5815f";
const NEW_REVISION: &str = "40046f131205f75c9f9e6609f70e437bb352cbc7";

/// A lock with one `ext4_server` package, carrying `source` when given.
///
/// Name: provisional.
fn ext4_lock(source: Option<&str>) -> String {
    let mut lock = "[[package]]\nname = \"ext4_server\"\nversion = \"0.0.0\"\n".to_string();
    if let Some(source) = source {
        lock.push_str(&format!("source = \"{source}\"\n"));
    }
    lock
}

/// Two pins extract their revisions and name different target folders.
///
/// Name: provisional.
#[test]
fn the_pin_revision_names_the_target_folder() {
    let old = ext4_pin_revision_from_lock(&ext4_lock(Some(&format!(
        "git+https://github.com/nifeos/ext4?rev={OLD_REVISION}#{OLD_REVISION}"
    ))))
    .unwrap()
    .unwrap();
    let new = ext4_pin_revision_from_lock(&ext4_lock(Some(&format!(
        "git+https://github.com/nifeos/ext4?rev={NEW_REVISION}#{NEW_REVISION}"
    ))))
    .unwrap()
    .unwrap();
    assert_eq!(old, OLD_REVISION);
    assert_eq!(new, NEW_REVISION);
    let old_target = ext4_target_relative(&old);
    let new_target = ext4_target_relative(&new);
    assert_ne!(old_target, new_target);
    assert!(old_target.contains(old.as_str()));
    assert!(new_target.contains(new.as_str()));
}

/// The workspace lock's pinned revision and the paths derived from it agree.
///
/// Name: provisional.
#[test]
fn the_workspace_lock_names_the_ext4_paths() {
    let lock = std::fs::read_to_string(workspace_root().join("Cargo.lock")).unwrap();
    let revision = ext4_pin_revision_from_lock(&lock).unwrap().unwrap();
    assert_eq!(revision.len(), 40);
    assert!(
        revision.bytes().all(|b| b.is_ascii_hexdigit()),
        "{revision}"
    );
    assert_eq!(ext4_pin_revision().unwrap(), revision);
    assert_eq!(
        ext4_target_dir().unwrap(),
        workspace_root()
            .join(ext4_target_relative(&revision))
            .display()
            .to_string()
    );
    assert_eq!(
        ext4_program_relative_elf("x86_64-unknown-none", "ext4_server_program").unwrap(),
        format!(
            "{}/x86_64-unknown-none/release/ext4_server_program",
            ext4_target_relative(&revision)
        )
    );
}

/// A lock without a single readable revision is refused.
///
/// Name: provisional.
#[test]
fn a_lock_without_one_revision_is_refused() {
    let no_package = "[[package]]\nname = \"other\"\nversion = \"0.0.0\"\n";
    let twice = format!("{}{}", ext4_lock(None), ext4_lock(None));
    let no_hash = ext4_lock(Some("git+https://github.com/nifeos/ext4"));
    let short = ext4_lock(Some("git+https://github.com/nifeos/ext4#abc"));
    let not_hex = ext4_lock(Some(&format!(
        "git+https://github.com/nifeos/ext4#{}",
        "g".repeat(40)
    )));
    for (name, lock) in [
        ("no ext4_server", no_package.to_string()),
        ("two ext4_server", twice),
        ("source without #", no_hash),
        ("short revision", short),
        ("non-hex revision", not_hex),
    ] {
        let error = ext4_pin_revision_from_lock(&lock).unwrap_err();
        assert!(!error.is_empty(), "{name}: empty error");
    }
}

/// A patched ext4 checkout has no source, so no revision is pinned.
///
/// Name: provisional.
#[test]
fn a_patched_ext4_checkout_has_no_revision() {
    assert_eq!(ext4_pin_revision_from_lock(&ext4_lock(None)).unwrap(), None);
}

/// A lock with `moho_abi` and `user_mode_runtime` at the given revisions.
///
/// Name: provisional.
fn contract_lock(moho_abi: &str, user_mode_runtime: &str) -> String {
    format!(
        "[[package]]\nname = \"moho_abi\"\nversion = \"0.1.0-pre.2\"\n\
         source = \"git+https://github.com/nifeos/moho_abi?rev={moho_abi}#{moho_abi}\"\n\
         [[package]]\nname = \"user_mode_runtime\"\nversion = \"0.1.0\"\n\
         source = \"git+https://github.com/nifeos/user_mode_runtime?rev={user_mode_runtime}#{user_mode_runtime}\"\n"
    )
}

/// The contract-pin check accepts matching lock texts and names both revisions when they
/// differ.
///
/// Name: provisional.
#[test]
fn contract_pins_agree_names_both_revisions_when_they_differ() {
    let display_moho = "1".repeat(40);
    let nife_moho = "2".repeat(40);
    let runtime = "3".repeat(40);
    let display = contract_lock(&display_moho, &runtime);
    let nife = contract_lock(&nife_moho, &runtime);
    assert!(contract_pins_agree(NEW_REVISION, &display, &display).is_ok());
    let error = contract_pins_agree(NEW_REVISION, &display, &nife).unwrap_err();
    assert!(
        error.contains(&display_moho) && error.contains(&nife_moho),
        "{error}"
    );
}

/// The contract-pin check accepts the one-time display exception.
///
/// Name: provisional.
#[test]
fn contract_pins_agree_accepts_the_display_exception() {
    let display = contract_lock(
        "a48dd443513375ebfe03098032bb13c4cc964dec",
        "320b51ef48315adacb82cfd2443e8229566aaaf1",
    );
    let nife = contract_lock(
        "52748df97b435160190471de1953a2e4d713f0d1",
        "ea82da26fd9e8637c3383afd7e53127662044762",
    );
    assert!(
        contract_pins_agree("5da7aabea17546417572e4339a8705866884e5d3", &display, &nife).is_ok()
    );
}

/// At the exception revision, a mismatch in either contract revision is still refused and names
/// both revisions.
///
/// Name: provisional.
#[test]
fn contract_pins_agree_refuses_a_mismatch_at_the_exception_revision() {
    let revision = "5da7aabea17546417572e4339a8705866884e5d3";
    let nife = contract_lock(
        "52748df97b435160190471de1953a2e4d713f0d1",
        "ea82da26fd9e8637c3383afd7e53127662044762",
    );
    let display_moho = contract_lock(OLD_REVISION, "320b51ef48315adacb82cfd2443e8229566aaaf1");
    let error = contract_pins_agree(revision, &display_moho, &nife).unwrap_err();
    assert!(
        error.contains(OLD_REVISION) && error.contains("52748df97b435160190471de1953a2e4d713f0d1"),
        "{error}"
    );
    let display_runtime = contract_lock(
        "a48dd443513375ebfe03098032bb13c4cc964dec",
        "320b51ef48315adacb82cfd2443e8229566aaaf1",
    );
    let nife_runtime = contract_lock(
        "a48dd443513375ebfe03098032bb13c4cc964dec",
        "ea82da26fd9e8637c3383afd7e53127662044762",
    );
    let error = contract_pins_agree(revision, &display_runtime, &nife_runtime).unwrap_err();
    assert!(
        error.contains("320b51ef48315adacb82cfd2443e8229566aaaf1")
            && error.contains("ea82da26fd9e8637c3383afd7e53127662044762"),
        "{error}"
    );
    // A differing display `user_mode_runtime` alone turns the exception off, so the `moho_abi`
    // pair, compared first, is named.
    let display_exception_runtime =
        contract_lock("a48dd443513375ebfe03098032bb13c4cc964dec", OLD_REVISION);
    let nife_exception = contract_lock(
        "52748df97b435160190471de1953a2e4d713f0d1",
        "ea82da26fd9e8637c3383afd7e53127662044762",
    );
    let error =
        contract_pins_agree(revision, &display_exception_runtime, &nife_exception).unwrap_err();
    assert!(
        error.contains("a48dd443513375ebfe03098032bb13c4cc964dec")
            && error.contains("52748df97b435160190471de1953a2e4d713f0d1"),
        "{error}"
    );
    // A differing nife `user_mode_runtime` alone turns the exception off the same way.
    let display_exception = contract_lock(
        "a48dd443513375ebfe03098032bb13c4cc964dec",
        "320b51ef48315adacb82cfd2443e8229566aaaf1",
    );
    let nife_exception_runtime =
        contract_lock("52748df97b435160190471de1953a2e4d713f0d1", OLD_REVISION);
    let error =
        contract_pins_agree(revision, &display_exception, &nife_exception_runtime).unwrap_err();
    assert!(
        error.contains("a48dd443513375ebfe03098032bb13c4cc964dec")
            && error.contains("52748df97b435160190471de1953a2e4d713f0d1"),
        "{error}"
    );
}

/// At the exception revision, the exception is refused when either nife revision is another,
/// naming both revisions of the differing crate.
///
/// Name: provisional.
#[test]
fn contract_pins_agree_refuses_the_exception_when_a_nife_revision_is_another() {
    let revision = "5da7aabea17546417572e4339a8705866884e5d3";
    let display = contract_lock(
        "a48dd443513375ebfe03098032bb13c4cc964dec",
        "320b51ef48315adacb82cfd2443e8229566aaaf1",
    );
    let nife_moho = contract_lock(OLD_REVISION, "ea82da26fd9e8637c3383afd7e53127662044762");
    let error = contract_pins_agree(revision, &display, &nife_moho).unwrap_err();
    assert!(
        error.contains("a48dd443513375ebfe03098032bb13c4cc964dec") && error.contains(OLD_REVISION),
        "{error}"
    );
    let nife_runtime = contract_lock("a48dd443513375ebfe03098032bb13c4cc964dec", OLD_REVISION);
    let error = contract_pins_agree(revision, &display, &nife_runtime).unwrap_err();
    assert!(
        error.contains("320b51ef48315adacb82cfd2443e8229566aaaf1") && error.contains(OLD_REVISION),
        "{error}"
    );
}

/// At another display revision, the exception revisions are refused and both `moho_abi`
/// revisions are named.
///
/// Name: provisional.
#[test]
fn contract_pins_agree_refuses_the_exception_revisions_at_another_display_revision() {
    let display = contract_lock(
        "a48dd443513375ebfe03098032bb13c4cc964dec",
        "320b51ef48315adacb82cfd2443e8229566aaaf1",
    );
    let nife = contract_lock(
        "52748df97b435160190471de1953a2e4d713f0d1",
        "ea82da26fd9e8637c3383afd7e53127662044762",
    );
    let error = contract_pins_agree(NEW_REVISION, &display, &nife).unwrap_err();
    assert!(
        error.contains("a48dd443513375ebfe03098032bb13c4cc964dec")
            && error.contains("52748df97b435160190471de1953a2e4d713f0d1"),
        "{error}"
    );
}

/// A lock with one `compositor` package, carrying `source` when given.
///
/// Name: provisional.
fn compositor_lock(source: Option<&str>) -> String {
    let mut lock = "[[package]]\nname = \"compositor\"\nversion = \"0.1.0\"\n".to_string();
    if let Some(source) = source {
        lock.push_str(&format!("source = \"{source}\"\n"));
    }
    lock
}

/// A patched display checkout has no source, so no revision is pinned.
///
/// Name: provisional.
#[test]
fn a_patched_display_checkout_has_no_revision() {
    assert_eq!(
        pin_revision_from_lock(&compositor_lock(None), "compositor").unwrap(),
        None
    );
    let revision = pin_revision_from_lock(
        &compositor_lock(Some(&format!(
            "git+https://github.com/nifeos/display?rev={NEW_REVISION}#{NEW_REVISION}"
        ))),
        "compositor",
    )
    .unwrap()
    .unwrap();
    assert_eq!(revision, NEW_REVISION);
}

/// A patched contract crate is refused as patched, not compared.
///
/// Name: provisional.
#[test]
fn a_patched_contract_crate_is_refused_as_patched() {
    let runtime = "3".repeat(40);
    let patched = format!(
        "[[package]]\nname = \"moho_abi\"\nversion = \"0.1.0-pre.2\"\n\
         [[package]]\nname = \"user_mode_runtime\"\nversion = \"0.1.0\"\n\
         source = \"git+https://github.com/nifeos/user_mode_runtime?rev={runtime}#{runtime}\"\n"
    );
    let regular = contract_lock(&"1".repeat(40), &runtime);
    let error = contract_pins_agree(NEW_REVISION, &patched, &regular).unwrap_err();
    assert!(
        error.contains("moho_abi") && error.contains("patched"),
        "{error}"
    );
}
