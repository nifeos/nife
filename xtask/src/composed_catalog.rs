//! **The text of a composed image's catalog** (milestone 909 (basalt composes the bootable image
//! from its packages)): reading the catalog `base-image` composes from, adding a test image's recipe
//! lines to it once each, and holding the result to the one page `jig` is handed. `base_image`
//! assembles the catalog; this module says what a catalog may be.
//!
//! Name: provisional, minted 2026-12-02 (UTC) by milestone/909-swish-check-on-composed-image.

use std::collections::BTreeMap;

/// Parse a catalog: `<stem> sha256:<64 hex>` lines, blank lines and `#` comments skipped, as
/// `cargo xtask package` writes it. Anything else is refused, because a line nobody reads is a
/// package nobody vouches for.
pub(crate) fn parse_catalog(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut lines = BTreeMap::new();
    for (number, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = line.split(' ');
        let (Some(stem), Some(digest), None) = (words.next(), words.next(), words.next()) else {
            return Err(format!(
                "line {}: {line:?} is not `<stem> sha256:<hex>`",
                number + 1
            ));
        };
        let digest = measured_boot::parse_digest(digest)
            .map_err(|why| format!("line {}: {why:?}: {digest}", number + 1))?;
        if lines
            .insert(stem.to_string(), crate::package::digest_label(&digest))
            .is_some()
        {
            return Err(format!("line {}: `{stem}` is listed twice", number + 1));
        }
    }
    Ok(lines)
}

/// **The test image's recipe packages** (milestone 909, the shell's check on a composed image):
/// the catalog lines of every `packages/*.recipe.toml` for `arch`, each built from this tree and
/// written to `target/packages`, where the check's package peer serves them and the disk's seed
/// reads them. They are what the check installs at the prompt (`greeting`, `duet`, `dialer` and
/// the rest), so none enters the archive; the image's catalog only vouches for them, as the tree's
/// image does. [`catalog_fits_a_page`] then holds the whole catalog to the page `jig` is handed.
///
/// Every recipe for `arch` is vouched for, so one whose program is not built refuses the catalog,
/// naming the program ([`crate::package::Unbuilt::Refuse`]), rather than leaving it out or
/// vouching for whatever an earlier build left in `target/`; `base-image --from <dir> --test`
/// builds them first ([`crate::package::build_recipe_programs`]).
pub(crate) fn test_recipe_catalog(root: &std::path::Path, arch: &str) -> Result<String, String> {
    crate::package::recipe_catalog(root, arch, crate::package::Unbuilt::Refuse)
}

/// **Add the test recipes' catalog lines to a composed catalog, once each.** A guard: the
/// composed catalog holds only the lines of the packages the image used, and no recipe today
/// shares a stem with a base package, so neither branch below is reached by any current tree. It
/// keeps the catalog well formed if one ever does: a line already there, word for word, is not
/// added again, and a stem already there under another digest is refused, because the catalog
/// would then vouch for two builds of one package.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/909-swish-check-on-composed-image.
pub(crate) fn add_recipe_lines(catalog: &mut String, recipes: &str) -> Result<(), String> {
    for line in recipes.lines().filter(|line| !line.trim().is_empty()) {
        let stem = line.split(' ').next().unwrap_or_default();
        let present = catalog
            .lines()
            .find(|kept| kept.split(' ').next() == Some(stem));
        match present {
            Some(kept) if kept == line => {}
            Some(kept) => {
                return Err(format!(
                    "`{stem}` is in the composed catalog as `{kept}` and the test recipes built \
                     `{line}`"
                ));
            }
            None => {
                catalog.push_str(line);
                catalog.push('\n');
            }
        }
    }
    Ok(())
}

/// **The size bound on a composed catalog**: `jig` is handed the catalog in one 4096-byte page,
/// with a zero byte after the text, so the text must be strictly shorter than the page. Checked on
/// every composed catalog, release or test, because the image that ships is the one it guards.
pub(crate) const CATALOG_PAGE_BYTES: usize = 4096;

/// **Refuse a composed catalog that does not fit the page `jig` is handed**
/// ([`CATALOG_PAGE_BYTES`]), naming its size, rather than build an image whose `jig` will not
/// spawn.
///
/// Name: provisional, minted 2026-12-02 (UTC) by milestone/909-swish-check-on-composed-image.
pub(crate) fn catalog_fits_a_page(arch: &str, catalog: &str) -> Result<(), String> {
    if catalog.len() >= CATALOG_PAGE_BYTES {
        return Err(format!(
            "the composed {arch} catalog is {} bytes, and jig is handed it in one \
             {CATALOG_PAGE_BYTES}-byte page",
            catalog.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_catalog_is_checked_line_by_line() {
        let catalog = parse_catalog(
            "# a comment\n\nuptime-0.1.0-aarch64 sha256:\
             7d8e7d1f6e1a5d3c5b10b1f1e0b9a7c3d4e5f60718293a4b5c6d7e8f90123456\n",
        )
        .unwrap();
        assert_eq!(catalog.len(), 1);
        let hex = "a".repeat(64);
        assert_eq!(
            parse_catalog(&format!("uptime-0.1.0-aarch64 {hex}")).unwrap_err(),
            "line 1: Unlabeled: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(
            parse_catalog("uptime-0.1.0-aarch64").unwrap_err(),
            "line 1: \"uptime-0.1.0-aarch64\" is not `<stem> sha256:<hex>`"
        );
        let line = format!("uptime-0.1.0-aarch64 sha256:{hex}");
        assert_eq!(
            parse_catalog(&format!("{line}\n{line}")).unwrap_err(),
            "line 2: `uptime-0.1.0-aarch64` is listed twice"
        );
    }

    #[test]
    fn adding_the_test_recipes_twice_leaves_one_line_each() {
        let digest = |d: char| format!("sha256:{}", d.to_string().repeat(64));
        let mut catalog = format!("base-swish-0.1.0-aarch64 {}\n", digest('a'));
        let recipes = format!(
            "uptime-0.1.0-aarch64 {}\ngreeting-0.3.0-aarch64 {}\n",
            digest('b'),
            digest('c')
        );
        add_recipe_lines(&mut catalog, &recipes).unwrap();
        let once = catalog.clone();
        add_recipe_lines(&mut catalog, &recipes).unwrap();
        assert_eq!(catalog, once);
        assert_eq!(catalog.lines().count(), 3);
        assert!(parse_catalog(&catalog).is_ok());
        // The same stem under another digest is two builds of one package.
        let rebuilt = format!("uptime-0.1.0-aarch64 {}\n", digest('d'));
        let refused = add_recipe_lines(&mut catalog, &rebuilt).unwrap_err();
        assert!(refused.contains("uptime-0.1.0-aarch64"), "{refused}");
        assert_eq!(catalog, once);
    }

    #[test]
    fn a_composed_catalog_must_be_shorter_than_the_page_jig_is_handed() {
        let line = format!("pkg-0.1.0-aarch64 sha256:{}\n", "0".repeat(64));
        let just_under = "x".repeat(CATALOG_PAGE_BYTES - 1);
        let full_page = "x".repeat(CATALOG_PAGE_BYTES);
        assert!(catalog_fits_a_page("aarch64", &line).is_ok());
        assert!(catalog_fits_a_page("aarch64", &just_under).is_ok());
        // The zero byte after the text needs the last byte of the page.
        let refused = catalog_fits_a_page("aarch64", &full_page).unwrap_err();
        assert!(refused.contains("4096 bytes"), "{refused}");
    }

    /// A workspace root with one recipe per kind of built member and an empty `target/`, as a
    /// checkout that composes `base-image --from <dir> --test` without having built anything is.
    fn unbuilt_root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("nife-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("packages")).unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        root
    }

    fn recipe(root: &std::path::Path, stem: &str, member: &str) {
        std::fs::write(
            root.join(format!("packages/{stem}.recipe.toml")),
            format!(
                "name = \"{stem}\"\nversion = \"0.1.0\"\narchitecture = \"aarch64\"\n\n\
                 [[member]]\n{member}\n"
            ),
        )
        .unwrap();
    }

    /// **A composed test image never vouches for its tree's leftovers** (milestone 909): with
    /// nothing built, the test recipes' catalog refuses, naming the program and the verb that
    /// builds it, where the tree's own image catalog leaves the `std` recipe out without a word.
    #[test]
    fn an_unbuilt_test_recipe_refuses_the_composed_catalog() {
        let root = unbuilt_root("composed-unbuilt-std");
        recipe(
            &root,
            "reach",
            "std_program = \"std_reach\"\nas = \"bin/reach\"",
        );
        let refused = test_recipe_catalog(&root, "aarch64").unwrap_err();
        assert!(
            refused.contains("std_exerciser/target/aarch64-unknown-nife/release/std_reach")
                && refused.contains("is not built")
                && refused.contains("cargo xtask base-packages aarch64 --test"),
            "{refused}"
        );
        assert_eq!(
            crate::package::recipe_catalog(&root, "aarch64", crate::package::Unbuilt::LeaveOut)
                .unwrap(),
            "",
            "the tree's own image still leaves an unbuilt std program's recipe out"
        );
        let _ = std::fs::remove_dir_all(&root);

        let root = unbuilt_root("composed-unbuilt-program");
        recipe(&root, "dialer", "program = \"dialer\"");
        let refused = test_recipe_catalog(&root, "aarch64").unwrap_err();
        assert!(
            refused.starts_with("packages/dialer.recipe.toml: ")
                && refused.contains("/dialer is not built")
                && refused.contains("cargo xtask base-packages aarch64 --test"),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
