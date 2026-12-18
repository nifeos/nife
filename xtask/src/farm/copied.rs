//! **The crate files the farm copies into `std` verbatim**, and where each one's source lives.
//!
//! Each file is named by its package and its path inside that package, never by a path in this
//! tree. The package's directory is the one `cargo metadata` gives for it (the parent of its
//! `manifest_path`), so a crate still under `crates/` is read from there, and a crate that has left
//! the tree and is pinned as a git or registry dependency is read from Cargo's checkout of that
//! pin. [`std_generate_modules`] copies these files and [`std_inputs_stamp`] hashes them, so both
//! read the same source.
//!
//! A child of `farm` (§282 (when a file is split, the parent becomes an index)): what was private
//! to `farm` is `pub(super)` here, which reaches the same modules.
//!
//! Name: provisional, minted 2026-11-11 (UTC) by lane/farm-sources-from-cargo-metadata, for the
//! module and the file.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use super::*;

/// One file the farm copies into `std`: the package that holds it, its path inside that package,
/// and its path under [`farm_std_src`].
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/farm-sources-from-cargo-metadata.
pub(super) struct CopiedFile {
    /// The package's name, as `cargo metadata` lists it, or `name@version` to pick one version.
    pub(super) package: &'static str,
    /// The file, relative to the package's directory.
    pub(super) file: &'static str,
    /// Where the copy goes, relative to [`farm_std_src`].
    pub(super) destination: &'static str,
}

/// Every file [`std_generate_modules`] copies, in the order it copies them.
///
/// Name: provisional, minted 2026-11-11 (UTC) by lane/farm-sources-from-cargo-metadata.
pub(super) const COPIED_FILES: [CopiedFile; 6] = [
    CopiedFile {
        package: "moho_abi",
        file: "src/lib.rs",
        destination: "sys/pal/nife/moho_abi.rs",
    },
    // The processor-address type `moho_abi` takes and returns (`VirtualCpuAddress`), copied
    // beside it because std cannot depend on a crate. The version picks the release `moho_abi`
    // pins out of the two in the graph; the device crates pin an older one.
    CopiedFile {
        package: "memory_address_kinds@0.1.0-pre.1",
        file: "src/lib.rs",
        destination: "sys/pal/nife/memory_address_kinds.rs",
    },
    // Each thread's cache in front of the heap (milestone 561 (a per-CPU allocator is what the
    // current-CPU page was for)), a sibling of it, so the two stay one grid.
    CopiedFile {
        package: "allocation_cache",
        file: "src/lib.rs",
        destination: "sys/alloc/nife/allocation_cache.rs",
    },
    // The heap's growth arithmetic (how many pages a grow plans, when a run succeeds, and what a
    // fresh run must add for a layout to fit), so std's heap grows by the same rule as
    // `memory_region_heap` rather than a restatement of it.
    CopiedFile {
        package: "memory_region_heap",
        file: "src/growth.rs",
        destination: "sys/alloc/nife/heap_growth.rs",
    },
    // The std runtime contract (milestone 595 (provisional)): the eight fixed slots and the three
    // shared pages, which `rt` re-exports. The progenitor places a std child's capabilities by
    // these numbers, so a drift here would be a program reading its heap budget out of the slot
    // its stdout went in.
    CopiedFile {
        package: "std_runtime_contract",
        file: "src/lib.rs",
        destination: "sys/pal/nife/runtimeproto.rs",
    },
    // The name resolver's client wire (milestone 384 (in a capability system the resolver is a
    // grant)), so `lookup_host` asks the resolver with the words it serves. Only
    // `src/domain_name_resolution.rs`: the rest of that module needs `domain_name_stub_resolver`,
    // which the PAL cannot name, so its feature-gated items are stripped from the copy. Milestone
    // 801 (packages over the internet).
    CopiedFile {
        package: "moho_abi",
        file: "src/domain_name_resolution.rs",
        destination: "sys/pal/nife/resolveproto.rs",
    },
];

/// Each copied package's directory, from one `cargo metadata` run over this workspace, or why it
/// could not be found. Asked once per process: the stamp and the copy both read it.
pub(super) fn copied_package_directories() -> &'static Result<BTreeMap<String, PathBuf>, String> {
    static DIRECTORIES: OnceLock<Result<BTreeMap<String, PathBuf>, String>> = OnceLock::new();
    DIRECTORIES.get_or_init(|| {
        let text = cargo_metadata()?;
        let names: Vec<&str> = COPIED_FILES.iter().map(|c| c.package).collect();
        package_directories(&text, &names)
    })
}

/// `cargo metadata --format-version 1` over this workspace, as text.
fn cargo_metadata() -> Result<String, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let manifest = workspace_root().join("Cargo.toml");
    let out = Command::new(&cargo)
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout)
        .map_err(|_| "cargo metadata printed something other than UTF-8".to_string())
}

/// The directory and version of one package in this workspace's dependency graph.
pub(super) fn package_directory_and_version(package: &str) -> Result<(PathBuf, String), String> {
    let text = cargo_metadata()?;
    let document = Json::parse(&text)?;
    let Some(Json::Array(packages)) = document.field("packages") else {
        return Err("cargo metadata has no `packages` list".to_string());
    };
    let mut found: Option<(PathBuf, String)> = None;
    for entry in packages {
        let (Some(Json::String(name)), Some(Json::String(version)), Some(Json::String(manifest))) = (
            entry.field("name"),
            entry.field("version"),
            entry.field("manifest_path"),
        ) else {
            continue;
        };
        if name != package {
            continue;
        }
        let directory = Path::new(manifest)
            .parent()
            .ok_or_else(|| format!("{package}: manifest path {manifest} has no directory"))?
            .to_path_buf();
        if let Some((earlier, _)) = &found
            && *earlier != directory
        {
            return Err(format!(
                "two packages are named {package} ({} and {}); expected exactly one",
                earlier.display(),
                directory.display()
            ));
        }
        found = Some((directory, version.clone()));
    }
    found.ok_or_else(|| format!("no package named {package} in this workspace's dependency graph"))
}

/// Each package of `names`, mapped to its directory (the parent of its `manifest_path`) in
/// `metadata`, the JSON `cargo metadata --format-version 1` prints.
///
/// A name may carry a version as Cargo spells a package id, `name@version`, to pick one of two
/// versions of a crate in the graph; the map is keyed by the name as given.
///
/// A name with no package fails, and so does a name that two packages with different manifests
/// share (two versions of one crate in the graph, and no version given), since the farm would not
/// know which to copy.
pub(crate) fn package_directories(
    metadata: &str,
    names: &[&str],
) -> Result<BTreeMap<String, PathBuf>, String> {
    let document = Json::parse(metadata)?;
    let Some(Json::Array(packages)) = document.field("packages") else {
        return Err("cargo metadata has no `packages` list".to_string());
    };
    let mut found: BTreeMap<String, PathBuf> = BTreeMap::new();
    for package in packages {
        let (Some(Json::String(package_name)), Some(Json::String(manifest))) =
            (package.field("name"), package.field("manifest_path"))
        else {
            continue;
        };
        let version = match package.field("version") {
            Some(Json::String(version)) => Some(version.as_str()),
            _ => None,
        };
        let Some(name) = names.iter().find(|wanted| match wanted.split_once('@') {
            Some((wanted_name, wanted_version)) => {
                wanted_name == package_name && Some(wanted_version) == version
            }
            None => **wanted == package_name.as_str(),
        }) else {
            continue;
        };
        let name = name.to_string();
        let directory = Path::new(manifest)
            .parent()
            .ok_or_else(|| format!("{name}: manifest path {manifest} has no directory"))?
            .to_path_buf();
        if let Some(earlier) = found.get(&name)
            && *earlier != directory
        {
            return Err(format!(
                "two packages are named {name} ({} and {}); the farm copies exactly one",
                earlier.display(),
                directory.display()
            ));
        }
        found.insert(name, directory);
    }
    if let Some(missing) = names.iter().find(|n| !found.contains_key(**n)) {
        return Err(format!(
            "no package named {missing} in this workspace's dependency graph"
        ));
    }
    Ok(found)
}

/// The name a stamped file is hashed under, so the stamp does not depend on where a checkout lives:
/// its path relative to the workspace root when it is inside the tree, as every file is today, or
/// `<package>/<path inside the package>` when it is in a package directory outside it.
pub(super) fn stamp_name(file: &Path, root: &Path, packages: &BTreeMap<String, PathBuf>) -> String {
    if let Ok(relative) = file.strip_prefix(root) {
        return relative.to_string_lossy().into_owned();
    }
    for (name, directory) in packages {
        if let Ok(relative) = file.strip_prefix(directory) {
            return format!("{name}/{}", relative.to_string_lossy());
        }
    }
    file.to_string_lossy().into_owned()
}

/// A JSON value, as much of one as reading `cargo metadata` needs: every value parses, and numbers
/// are kept as their text, since nothing here reads one.
#[derive(Debug, PartialEq)]
pub(super) enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// Parse one JSON document, refusing anything after it but whitespace.
    pub(super) fn parse(text: &str) -> Result<Json, String> {
        let mut reader = JsonReader {
            bytes: text.as_bytes(),
            at: 0,
        };
        let value = reader.value()?;
        reader.whitespace();
        if reader.at != reader.bytes.len() {
            return Err(format!("JSON: trailing text at byte {}", reader.at));
        }
        Ok(value)
    }

    /// The value of `key` in an object, or `None` for a missing key or a value that is not one.
    pub(super) fn field(&self, key: &str) -> Option<&Json> {
        let Json::Object(fields) = self else {
            return None;
        };
        fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

/// The cursor [`Json::parse`] reads with.
struct JsonReader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl JsonReader<'_> {
    fn whitespace(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn fail<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("JSON: {what} at byte {}", self.at))
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, String> {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(value)
        } else {
            self.fail("unknown word")
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.whitespace();
        match self.bytes.get(self.at) {
            None => self.fail("unexpected end"),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'"') => self.string().map(Json::String),
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.whitespace();
                if self.bytes.get(self.at) == Some(&b']') {
                    self.at += 1;
                    return Ok(Json::Array(items));
                }
                loop {
                    items.push(self.value()?);
                    self.whitespace();
                    match self.bytes.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(b']') => {
                            self.at += 1;
                            return Ok(Json::Array(items));
                        }
                        _ => return self.fail("expected , or ]"),
                    }
                }
            }
            Some(b'{') => {
                self.at += 1;
                let mut fields = Vec::new();
                self.whitespace();
                if self.bytes.get(self.at) == Some(&b'}') {
                    self.at += 1;
                    return Ok(Json::Object(fields));
                }
                loop {
                    self.whitespace();
                    if self.bytes.get(self.at) != Some(&b'"') {
                        return self.fail("expected a key");
                    }
                    let key = self.string()?;
                    self.whitespace();
                    if self.bytes.get(self.at) != Some(&b':') {
                        return self.fail("expected :");
                    }
                    self.at += 1;
                    fields.push((key, self.value()?));
                    self.whitespace();
                    match self.bytes.get(self.at) {
                        Some(b',') => self.at += 1,
                        Some(b'}') => {
                            self.at += 1;
                            return Ok(Json::Object(fields));
                        }
                        _ => return self.fail("expected , or }"),
                    }
                }
            }
            Some(b'-' | b'0'..=b'9') => {
                let start = self.at;
                while matches!(
                    self.bytes.get(self.at),
                    Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                ) {
                    self.at += 1;
                }
                let text = std::str::from_utf8(&self.bytes[start..self.at])
                    .map_err(|_| "JSON: a number that is not text".to_string())?;
                Ok(Json::Number(text.to_string()))
            }
            Some(_) => self.fail("unexpected character"),
        }
    }

    /// A string, with the cursor on its opening quote.
    fn string(&mut self) -> Result<String, String> {
        self.at += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(&byte) = self.bytes.get(self.at) else {
                return self.fail("unterminated string");
            };
            self.at += 1;
            match byte {
                b'"' => {
                    return String::from_utf8(out)
                        .map_err(|_| "JSON: a string that is not UTF-8".to_string());
                }
                b'\\' => {
                    let Some(&escape) = self.bytes.get(self.at) else {
                        return self.fail("unterminated escape");
                    };
                    self.at += 1;
                    let c = match escape {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.unicode_escape()?,
                        _ => return self.fail("unknown escape"),
                    };
                    let mut buffer = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
                }
                _ => out.push(byte),
            }
        }
    }

    /// The character of a `\u` escape, with the cursor after the `u`; a surrogate pair is read as
    /// the one character it encodes.
    fn unicode_escape(&mut self) -> Result<char, String> {
        let high = self.four_hex()?;
        let code = if (0xD800..0xDC00).contains(&high) {
            if !self.bytes[self.at..].starts_with(b"\\u") {
                return self.fail("a lone surrogate");
            }
            self.at += 2;
            let low = self.four_hex()?;
            if !(0xDC00..0xE000).contains(&low) {
                return self.fail("a lone surrogate");
            }
            0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
        } else {
            high
        };
        char::from_u32(code).map_or_else(|| self.fail("an invalid character"), Ok)
    }

    fn four_hex(&mut self) -> Result<u32, String> {
        let digits = self
            .bytes
            .get(self.at..self.at + 4)
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| u32::from_str_radix(d, 16).ok());
        match digits {
            Some(value) => {
                self.at += 4;
                Ok(value)
            }
            None => self.fail("a bad \\u escape"),
        }
    }
}
