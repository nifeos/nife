//! **Every file `jig` installed, held against the package it came from**: for each row an install
//! wrote in any generation of the installed-programs table, the program's bytes on the volume must
//! be the bytes its package holds.
//!
//! The guest's word that it installed a program, and a table that names it, do not say what the
//! file system stored. This reads the file from outside the guest and compares it with the package
//! built on the host. It is pure over a reader, so its tests need neither an emulator nor
//! `debugfs`; [`crate::disk_check`] supplies the reader.
//!
//! **Every generation counts**, not only the live one: `jig remove` and `jig rollback` write a
//! table and delete no file, so an older generation's files are still on the volume. **The row's
//! digest picks the package**: the gate's package source serves a tampered `uptime` under its
//! genuine name, so a file name alone does not say which build an install took.
//!
//! After a rollback, a lost generation numbered above the live one is not seen, because the table
//! does not record the highest number.
//!
//! Name: provisional, minted 2026-12-25 (UTC) by lane/5313-installed-files.

use std::collections::BTreeSet;
use std::path::PathBuf;

use installed_programs::Entry;
use package_archive::Package;

/// A path on the volume (no leading `/`) to its bytes, empty when there is no such file.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-installed-files.
pub(crate) type ReadFile<'a> = &'a dyn Fn(&str) -> Vec<u8>;

/// **Compare every file an install placed with its package**, and return the paths compared,
/// sorted. `generations` is (name, text) of every generation on the volume, and `packages` the
/// directories that hold this `architecture`'s package files.
///
/// A row whose package is [`installed_programs::OWNER`] is skipped: a base row or an owner's
/// vouch, for which no install placed a file. `Err` says why: a generation that is missing, is
/// empty or does not parse, a table that names no installed program, a row no package holds, or a
/// file that differs.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-installed-files.
pub(crate) fn installed_files(
    generations: &[(String, String)],
    read: ReadFile,
    architecture: &str,
    packages: &[PathBuf],
) -> Result<Vec<String>, String> {
    let mut compared = BTreeSet::new();
    // Generations are numbered from 1 and never deleted, so a gap is a file the volume lost.
    let named = |n: &usize| generations.iter().any(|(name, _)| *name == n.to_string());
    if let Some(lost) = (1..=generations.len()).find(|n| !named(n)) {
        return Err(format!("generation {lost} is missing"));
    }
    for (name, text) in generations {
        if text.is_empty() {
            return Err(format!("generation {name} is empty"));
        }
        for row in installed_programs::entries(text) {
            let row = row.map_err(|e| format!("generation {name} is unreadable: {e:?}"))?;
            if row.package == installed_programs::OWNER {
                continue;
            }
            let path = format!(
                "{}/{}/{}/{}",
                installed_programs::PACKAGES,
                row.package,
                row.version,
                row.program
            );
            if !compared.insert((path.clone(), row.digest)) {
                continue;
            }
            let want = package_program(packages, architecture, &row)?;
            same_bytes(&path, &read(&path), &want)?;
        }
    }
    if compared.is_empty() {
        return Err("no generation names a program jig installed".into());
    }
    Ok(compared.into_iter().map(|(path, _)| path).collect())
}

/// **Whether generation 2 is generation 1 with one install added**, and how many rows it kept.
/// `first` and `second` are the two generations' texts: every row of `first` must be in `second`
/// unchanged, and `second` must add at least one row, each of `package` at `version`. `Err` says
/// which does not hold.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-launch-volume-install.
pub(crate) fn one_install_added(
    first: &str,
    second: &str,
    package: &str,
    version: &str,
) -> Result<usize, String> {
    let rows = |name: u32, text| {
        let rows = installed_programs::entries(text)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("generation {name} is unreadable: {e:?}"))?;
        if rows.is_empty() {
            return Err(format!("generation {name} has no row"));
        }
        Ok(rows)
    };
    let first = rows(1, first)?;
    let second = rows(2, second)?;
    if let Some(lost) = first.iter().find(|row| !second.contains(row)) {
        return Err(format!("generation 2 lost {}", lost.program));
    }
    let added: Vec<_> = second.iter().filter(|row| !first.contains(row)).collect();
    if let Some(row) = added
        .iter()
        .find(|row| row.package != package || row.version != version)
    {
        return Err(format!(
            "generation 2 has an unexpected row: {} of {} {}",
            row.program, row.package, row.version
        ));
    }
    if added.is_empty() {
        return Err("generation 2 added no row".into());
    }
    Ok(first.len())
}

/// The bytes of `row`'s program from the first directory of `packages` whose package of that name
/// and version holds them with the row's digest. Every directory is tried, since two can hold
/// different builds under one file name.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-installed-files.
fn package_program(
    packages: &[PathBuf],
    architecture: &str,
    row: &Entry,
) -> Result<Vec<u8>, String> {
    let file = format!("{}-{}-{architecture}.nifepkg", row.package, row.version);
    for directory in packages {
        let path = directory.join(&file);
        if !path.exists() {
            continue;
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let package = Package::parse(&bytes)
            .map_err(|e| format!("{} does not parse: {e:?}", path.display()))?;
        let program = (0..package.len())
            .find(|&i| package_archive::program_name(&package, i) == Some(row.program))
            .and_then(|i| package.member(i));
        if let Some(program) = program
            && package_archive::sha256(program) == row.digest
        {
            return Ok(program.to_vec());
        }
    }
    Err(format!(
        "no package here holds {} of {} {} with the digest its row records",
        row.program, row.package, row.version
    ))
}

/// Whether the file at `path` holds `want`: lengths first, then the first byte that differs.
///
/// Name: provisional, minted 2026-12-25 (UTC) by lane/5313-installed-files.
fn same_bytes(path: &str, found: &[u8], want: &[u8]) -> Result<(), String> {
    if found.len() != want.len() {
        return Err(format!(
            "`{path}` is {} bytes on the volume and {} in its package",
            found.len(),
            want.len()
        ));
    }
    match found.iter().zip(want).position(|(a, b)| a != b) {
        Some(offset) => Err(format!(
            "`{path}` differs from its package at byte {offset}"
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const ARCHITECTURE: &str = "aarch64";
    const ALTO: &[u8] = b"the alto program";
    const TENOR: &[u8] = b"the tenor program";
    const SOLO: &[u8] = b"the solo program";
    const ALTO_PATH: &str = "packages/duet/0.1.0/alto";
    const TENOR_PATH: &str = "packages/duet/0.1.0/tenor";
    const SOLO_PATH: &str = "packages/solo/0.1.0/solo";

    /// An empty temporary directory of this test's own.
    fn directory(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nife-installed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Write `<package>-0.1.0-aarch64.nifepkg` into `dir`.
    fn package(dir: &std::path::Path, package: &str, members: &[(&str, &[u8])]) {
        let attributes = package_archive::Attributes {
            name: package,
            version: "0.1.0",
            architecture: ARCHITECTURE,
        };
        let mut file = vec![0u8; package_archive::package_size(members)];
        package_archive::write_package(&attributes, members, &mut file).unwrap();
        let name = format!("{package}-0.1.0-{ARCHITECTURE}.nifepkg");
        std::fs::write(dir.join(name), file).unwrap();
    }

    /// Packages `duet` (programs `alto` and `tenor`) and `solo`.
    fn packages(name: &str) -> PathBuf {
        let dir = directory(name);
        package(&dir, "duet", &[("bin/alto", ALTO), ("bin/tenor", TENOR)]);
        package(&dir, "solo", &[("solo", SOLO)]);
        dir
    }

    fn row<'a>(program: &'a str, package: &'a str, bytes: &[u8]) -> Entry<'a> {
        Entry {
            program,
            version: "0.1.0",
            package,
            digest: package_archive::sha256(bytes),
            manager: "jig",
        }
    }

    /// The generation `name`: the rows written one at a time, as installs do.
    fn generation(name: &str, rows: &[Entry]) -> (String, String) {
        let mut table = String::new();
        for row in rows {
            let mut out = [0u8; 4096];
            let n = installed_programs::with_entry(&table, row, false, &mut out).unwrap();
            table = String::from_utf8(out[..n].to_vec()).unwrap();
        }
        (name.to_string(), table)
    }

    fn volume() -> BTreeMap<&'static str, Vec<u8>> {
        BTreeMap::from([
            (ALTO_PATH, ALTO.to_vec()),
            (TENOR_PATH, TENOR.to_vec()),
            (SOLO_PATH, SOLO.to_vec()),
        ])
    }

    fn check(
        generations: &[(String, String)],
        volume: &BTreeMap<&str, Vec<u8>>,
        packages: &[PathBuf],
    ) -> Result<Vec<String>, String> {
        let read = |path: &str| volume.get(path).cloned().unwrap_or_default();
        installed_files(generations, &read, ARCHITECTURE, packages)
    }

    fn both_packages() -> [(String, String); 1] {
        [generation(
            "1",
            &[
                row("alto", "duet", ALTO),
                row("tenor", "duet", TENOR),
                row("solo", "solo", SOLO),
            ],
        )]
    }

    #[test]
    fn every_installed_program_is_compared_with_its_package() {
        let dir = packages("every");
        let base = Entry {
            version: installed_programs::NO_VERSION,
            manager: installed_programs::OWNER,
            ..row("swish", installed_programs::OWNER, b"a base program")
        };
        let vouch = Entry {
            program: "a.out",
            ..base
        };
        let alto = row("alto", "duet", ALTO);
        let tenor = row("tenor", "duet", TENOR);
        let generations = [
            generation("1", &[base, alto, tenor, row("solo", "solo", SOLO)]),
            generation("2", &[base, vouch, alto, tenor]),
        ];
        // The volume holds nothing for the base row or the vouch, so reading either would fail.
        let all = check(&generations, &volume(), std::slice::from_ref(&dir));
        assert_eq!(
            all,
            Ok(vec![
                ALTO_PATH.to_string(),
                TENOR_PATH.to_string(),
                SOLO_PATH.to_string()
            ])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_changed_byte_is_refused() {
        let dir = packages("changed");
        let mut volume = volume();
        *volume.get_mut(TENOR_PATH).unwrap().last_mut().unwrap() ^= 1;
        let refused = check(&both_packages(), &volume, std::slice::from_ref(&dir)).unwrap_err();
        assert_eq!(
            refused,
            format!(
                "`{TENOR_PATH}` differs from its package at byte {}",
                TENOR.len() - 1
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_short_or_missing_file_is_refused() {
        let dir = packages("short");
        let mut volume = volume();
        volume.get_mut(SOLO_PATH).unwrap().pop();
        let refused = check(&both_packages(), &volume, std::slice::from_ref(&dir)).unwrap_err();
        let sizes = |found: usize| {
            format!(
                "`{SOLO_PATH}` is {found} bytes on the volume and {} in its package",
                SOLO.len()
            )
        };
        assert_eq!(refused, sizes(SOLO.len() - 1));
        volume.remove(SOLO_PATH);
        let refused = check(&both_packages(), &volume, std::slice::from_ref(&dir)).unwrap_err();
        assert_eq!(refused, sizes(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_row_no_package_holds_is_refused() {
        let dir = packages("unheld");
        let generations = [generation("1", &[row("solo", "solo", b"another build")])];
        let refused = check(&generations, &volume(), std::slice::from_ref(&dir)).unwrap_err();
        assert_eq!(
            refused,
            "no package here holds solo of solo 0.1.0 with the digest its row records"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_later_directory_can_hold_the_package() {
        let first = directory("first");
        package(&first, "solo", &[("solo", b"another build")]);
        let second = packages("second");
        let generations = [generation("1", &[row("solo", "solo", SOLO)])];
        let found = check(&generations, &volume(), &[first.clone(), second.clone()]);
        assert_eq!(found, Ok(vec![SOLO_PATH.to_string()]));
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn an_unreadable_generation_is_refused() {
        let broken = [("1".to_string(), "not a row\n".to_string())];
        let refused = check(&broken, &volume(), &[]).unwrap_err();
        assert_eq!(refused, "generation 1 is unreadable: Malformed");
        let base = Entry {
            version: installed_programs::NO_VERSION,
            manager: installed_programs::OWNER,
            ..row("swish", installed_programs::OWNER, b"a base program")
        };
        let refused = check(&[generation("1", &[base])], &volume(), &[]).unwrap_err();
        assert_eq!(refused, "no generation names a program jig installed");

        let dir = packages("empty");
        let generations = [
            generation("1", &[row("solo", "solo", SOLO)]),
            ("2".to_string(), String::new()),
        ];
        let refused = check(&generations, &volume(), std::slice::from_ref(&dir)).unwrap_err();
        assert_eq!(refused, "generation 2 is empty");

        let generations = [
            generation("1", &[row("solo", "solo", SOLO)]),
            generation("3", &[row("solo", "solo", SOLO)]),
        ];
        let refused = check(&generations, &volume(), std::slice::from_ref(&dir)).unwrap_err();
        assert_eq!(refused, "generation 2 is missing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_second_generation_keeps_the_first_and_adds_one_package() {
        let base = Entry {
            version: installed_programs::NO_VERSION,
            manager: installed_programs::OWNER,
            ..row("swish", installed_programs::OWNER, b"a base program")
        };
        let solo = row("solo", "solo", SOLO);
        let alto = row("alto", "duet", ALTO);
        let text = |rows: &[Entry]| generation("1", rows).1;
        let added = |first: &str, second: &str| one_install_added(first, second, "duet", "0.1.0");

        let first = text(&[base, solo]);
        assert_eq!(added(&first, &text(&[base, solo, alto])), Ok(2));
        assert_eq!(
            added(&first, &text(&[base, alto])),
            Err("generation 2 lost solo".into())
        );
        let other = row("tenor", "other", TENOR);
        assert_eq!(
            added(&first, &text(&[base, solo, alto, other])),
            Err("generation 2 has an unexpected row: tenor of other 0.1.0".into())
        );
        assert_eq!(
            added(&first, &first),
            Err("generation 2 added no row".into())
        );
        assert_eq!(
            added("not a row\n", &first),
            Err("generation 1 is unreadable: Malformed".into())
        );
        assert_eq!(added("", &first), Err("generation 1 has no row".into()));
    }
}
