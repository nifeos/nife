//! **The modules generated into std verbatim** from host-tested crates, and the doc-example strip
//! (milestone 68 (code-quality gates)) and module inlining that copy needs.
//!
//! A child of `farm` (§282 (when a file is split, the parent becomes an index)): what was private
//! to `farm` is `pub(super)` here, which reaches the same modules.
//!
//! Name: provisional (lane maintainer/near-ceiling-splits, 2026-10-12 UTC), for the module and the
//! file.

use super::*;

/// Remove `# Examples` sections from the doc comments of `body`, a file about to be copied into the
/// patched std sysroot, and return the rest.
///
/// A doctest there says `use moho_abi::entropy::...`, but the copy is an inner module of `std`
/// (`sys/pal/nife/moho_abi.rs`), so the example would teach a PAL reader something false
/// (milestone 68). Nothing runs std's doctests, so this fixes documentation, not the build, and the
/// workspace crates keep their examples where they are checked. A `# Examples` heading goes with
/// everything under it, up to the next heading at the same level or the end of the doc block;
/// prose and `text` blocks elsewhere survive. Fence state is tracked, so a hidden doctest line
/// (`# use ...`) inside a code block is not mistaken for that next heading.
pub(super) fn strip_doc_examples(body: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        let Some(content) = trimmed
            .strip_prefix("//!")
            .or_else(|| trimmed.strip_prefix("///"))
        else {
            // Any non-doc line ends the doc block, and with it the section being skipped.
            skipping = false;
            in_fence = false;
            out.push(line);
            continue;
        };
        let content = content.trim();
        if skipping {
            if content.starts_with("```") {
                in_fence = !in_fence;
            } else if !in_fence && content.starts_with("# ") {
                skipping = false;
                out.push(line);
            }
            continue;
        }
        if content == "# Examples" || content == "# Example" {
            skipping = true;
            continue;
        }
        out.push(line);
    }
    out.join("\n")
}

/// Generate `moho_abi.rs` and the other contracts verbatim from the host-tested crates, so each has
/// exactly one definition. The files are [`COPIED_FILES`], each read from the directory
/// [`copied_package_directories`] gives for its package, so a crate pinned outside this tree is
/// copied from Cargo's checkout of the pin. The heap is [`std_generate_talc`]'s. The transform
/// strips crate-level inner attributes (`#![no_std]`, illegal in a non-root module), any trailing
/// `#[cfg(test)]` module, and any `# Examples` section (see [`strip_doc_examples`] for why that
/// last one). A crate's `#[cfg(doctest)]` item that includes its README stays in the copy, and is
/// harmless there: nothing sets `doctest` when `std` builds, so the item and its README path are
/// never read.
pub(super) fn std_generate_modules() -> bool {
    let directories = match copied_package_directories() {
        Ok(directories) => directories,
        Err(e) => {
            eprintln!("std-src: cannot find the crates std copies: {e}");
            return false;
        }
    };
    let jobs = COPIED_FILES.iter().map(|copied| {
        (
            copied,
            directories[copied.package].join(copied.file),
            farm_std_src().join(copied.destination),
        )
    });
    for (copied, src, dst) in jobs {
        let Ok(text) = std::fs::read_to_string(&src) else {
            eprintln!("std-src: cannot read {}", src.display());
            return false;
        };
        let body = match copied_body(&src, &text) {
            Ok(body) => body,
            Err(e) => {
                eprintln!("std-src: {}: {e}", src.display());
                return false;
            }
        };
        let body = format!("{}\n", strip_doc_examples(&body).trim_end());
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // A copied file that names `moho_abi::layout` (`std_runtime_contract`'s tests do) reads it
        // inside std as a sibling module, not a crate.
        let body = body.replace("moho_abi::layout::", "super::moho_abi::layout::");
        // The one copied crate whose modules name its own root: inside std the root is std's, and
        // the copy is `sys::moho_abi`.
        // `moho_abi` names the processor-address type by its crate, `memory_address_kinds`, which
        // inside std is the sibling module copied beside it.
        let body = if copied.package == "moho_abi" {
            crate_paths_under(
                &root_paths_under(&body, "crate::sys::moho_abi::"),
                "memory_address_kinds::",
                "crate::sys::pal::nife::memory_address_kinds::",
            )
        } else {
            body
        };
        if let Err(e) = std::fs::write(&dst, body) {
            eprintln!("std-src: cannot write {}: {e}", dst.display());
            return false;
        }
    }
    true
}

/// `body` with each `crate::` path starting at `root` instead. A macro's `$crate::` and a name that
/// only ends in `crate` stay as they are.
///
/// Name: provisional, minted 2026-12-02 (UTC) by lane/1160-clock-from-moho-abi.
pub(super) fn root_paths_under(body: &str, root: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find("crate::") {
        let (before, found) = rest.split_at(at);
        out.push_str(before);
        let is_a_path_root =
            !before.ends_with(|c: char| c == '$' || c == '_' || c.is_alphanumeric());
        out.push_str(if is_a_path_root { root } else { "crate::" });
        rest = &found["crate::".len()..];
    }
    out.push_str(rest);
    out
}

/// `body` with each path that starts at the crate `name` (`name` ends in `::`) starting at `root`
/// instead. A path already under another (`a::name::`, `$crate::name::`) and a name that only ends
/// in `name` stay as they are.
///
/// Name: provisional.
pub(super) fn crate_paths_under(body: &str, name: &str, root: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find(name) {
        let (before, found) = rest.split_at(at);
        out.push_str(before);
        let is_a_path_root =
            !before.ends_with(|c: char| c == ':' || c == '$' || c == '_' || c.is_alphanumeric());
        out.push_str(if is_a_path_root { root } else { name });
        rest = &found[name.len()..];
    }
    out.push_str(rest);
    out
}

/// What a column-0 `#[macro_export]` becomes in a copy. An exported macro would be a public item of
/// `std` with no stability attribute, which std refuses, and a program's `carry_interfaces!` is no
/// use inside std, so the copy keeps the macro as a private one that nothing calls.
///
/// Name: provisional, minted 2026-12-07 (UTC) by lane 1152-interfaces-note-from-moho-abi.
const MACRO_EXPORT_REPLACEMENT: &str = "#[allow(unused_macros)]";

/// One copied file's text as std takes it, before the doc-example strip: `text`, read from `src`,
/// without its crate-level inner attributes and its trailing `#[cfg(test)]` module, with a column-0
/// `#[macro_export]` made private ([`MACRO_EXPORT_REPLACEMENT`]) and each
/// column-0 `pub mod x;` inlined. Refuses a file
/// whose `pub mod` file cannot be read, and one that still names a source file the copy leaves behind
/// ([`references_left_behind`]).
pub(super) fn copied_body(src: &Path, text: &str) -> Result<String, String> {
    let mut body: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("#!["))
        .map(|l| {
            if l == "#[macro_export]" {
                MACRO_EXPORT_REPLACEMENT
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    if let Some(idx) = body.find("\n#[cfg(test)]\nmod tests") {
        body.truncate(idx);
    }
    let modules = out_of_line_modules(src, &body);
    let dir = src.parent().unwrap_or(Path::new("."));
    let body = inline_modules(&body, |path| {
        if !path.contains('/') {
            let (_, found) = modules.iter().find(|(n, _)| n == path)?;
            return std::fs::read_to_string(found).ok();
        }
        std::fs::read_to_string(dir.join(format!("{path}.rs"))).ok()
    })?;
    let left_behind = references_left_behind(&body);
    if !left_behind.is_empty() {
        return Err(format!(
            "`{}` names a source file the copy leaves behind; keep a copied crate to its file and \
             its column-0 `pub mod` files",
            left_behind.join("`, `")
        ));
    }
    Ok(body)
}

/// The modules a crate root names out of line, as a column-0 `pub mod x;`, each with the `x.rs`
/// beside the root that holds it. Only that form: a `mod x;` or a `#[cfg(test)] mod tests;` is not
/// public, so it is nothing std copies.
pub(super) fn out_of_line_modules(root_file: &Path, text: &str) -> Vec<(String, PathBuf)> {
    let dir = root_file.parent().unwrap_or(Path::new("."));
    text.lines()
        .filter_map(|l| l.strip_prefix("pub mod ")?.strip_suffix(';'))
        .filter(|name| {
            !name.is_empty() && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        })
        .map(|name| (name.to_string(), dir.join(format!("{name}.rs"))))
        .collect()
}

/// Put each column-0 `pub mod x;` in `body` back inline, as `pub mod x {`, the text `read(x)`
/// returns indented four spaces, and `}`, so a crate split into module files still generates the
/// one file std builds (milestone 845, §274). An empty line stays empty, so nothing gains
/// trailing whitespace. A module file may end with `#[cfg(test)] mod tests;`: it is copied with
/// the rest, and std never builds with `cfg(test)`, so the file it names is never looked for.
/// A `pub mod x;` inside a module file is followed into the directory named for that module, to
/// any depth; a plain `mod x;` there is not, so it fails the std build loudly rather than being
/// skipped.
pub(super) fn inline_modules(
    body: &str,
    read: impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    inline_modules_under(body, "", &read)
}

/// [`inline_modules`] for a body whose own file is `prefix` (empty for the crate root, otherwise
/// the path of a module without its `.rs`, as `file_system`): a module file may name column-0
/// `pub mod x;` modules of its own, whose files live in a directory named for it (`file_system/x.rs`),
/// and these are inlined the same way, to any depth. `read` is given the path of the module's file
/// without its `.rs`.
fn inline_modules_under(
    body: &str,
    prefix: &str,
    read: &impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let names = out_of_line_modules(Path::new("lib.rs"), body);
    let mut out: Vec<String> = Vec::new();
    for line in body.lines() {
        let name = line
            .strip_prefix("pub mod ")
            .and_then(|l| l.strip_suffix(';'))
            .filter(|n| names.iter().any(|(m, _)| m == n));
        let Some(name) = name else {
            out.push(line.to_string());
            continue;
        };
        let path = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        let Some(text) = read(&path) else {
            return Err(format!("cannot read the file of `pub mod {name};`"));
        };
        let text = without_inner_doc_attributes(&text);
        let text = inline_modules_under(&text, &path, read)?;
        out.push(format!("pub mod {name} {{"));
        for l in text.trim_end().lines() {
            out.push(if l.is_empty() {
                String::new()
            } else {
                format!("    {l}")
            });
        }
        out.push("}".to_string());
    }
    Ok(out.join("\n"))
}

/// `text`, a module file, without its column-0 inner doc attributes (`#![doc = ...]`). A module
/// file may take its documentation from a file beside the crate, as
/// `#![doc = include_str!("../docs/x.md")]`, which the copy leaves behind; std's copy is never
/// documented, so the copy drops the attribute, as it drops the crate root's inner attributes in
/// [`copied_body`]. Every other inner attribute stays, since it may change how the module builds.
fn without_inner_doc_attributes(text: &str) -> String {
    let mut out: Vec<&str> = text.lines().filter(|l| !l.starts_with("#![doc")).collect();
    if text.ends_with('\n') {
        out.push("");
    }
    out.join("\n")
}

/// The lines of `body`, a copied file after [`inline_modules`], that name a source file the copy
/// leaves behind: an out-of-line `mod x;` (any visibility, at any indentation) or an `include!`,
/// `include_str!` or `include_bytes!`. Each comes back trimmed, and an empty answer means the copy
/// stands alone.
///
/// The copy is one file inside std, so a crate it is taken from keeps to that file and the
/// column-0 `pub mod` files it inlines (milestone 1084 (`current_cpu_contract`: what an outside
/// maintainer would fix before it leaves), item 12). Without this, a second file added in a crate's
/// own repository breaks std's build with an error that points at the copy, not at the crate.
/// An item whose attributes include `#[cfg(test)]`, `#[cfg(kani)]` or `#[cfg(doctest)]` (or an
/// `any(...)` of only those, or an `all(...)` that requires one) is allowed: nothing sets them
/// when std builds, so the file it names is never read. A comment line is skipped. A line inside a
/// string literal reads as code, so a false refusal there fails loudly, never silently.
pub(super) fn references_left_behind(body: &str) -> Vec<String> {
    const INCLUDES: [&str; 3] = ["include!(", "include_str!(", "include_bytes!("];
    let mut found = Vec::new();
    let mut gated = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        let names_include = INCLUDES.iter().any(|m| trimmed.contains(m));
        if trimmed.starts_with("#[") {
            gated |= is_build_time_only_gate(trimmed);
            if names_include && !gated {
                found.push(trimmed.to_string());
            }
            continue;
        }
        if (names_include || is_out_of_line_module(trimmed)) && !gated {
            found.push(trimmed.to_string());
        }
        gated = false;
    }
    found
}

/// Whether `attribute` is a `#[cfg(...)]` that std's build never sets: `test`, `kani`, `doctest`,
/// an `any(...)` of only those, or an `all(...)` that requires one of them.
fn is_build_time_only_gate(attribute: &str) -> bool {
    const UNSET: [&str; 3] = ["test", "kani", "doctest"];
    let Some(inner) = attribute
        .strip_prefix("#[cfg(")
        .and_then(|a| a.strip_suffix(")]"))
    else {
        return false;
    };
    let unset = |predicate: &str| UNSET.contains(&predicate.trim());
    if let Some(list) = inner.strip_prefix("any(").and_then(|i| i.strip_suffix(')')) {
        return list.split(',').all(unset);
    }
    // A nested list does not split on its commas, so `all(any(x, test), y)` is refused.
    if let Some(list) = inner.strip_prefix("all(").and_then(|i| i.strip_suffix(')'))
        && !list.contains('(')
    {
        return list.split(',').any(unset);
    }
    unset(inner)
}

/// Whether `line` (trimmed) declares a module whose body is in another file: `mod x;`, with any
/// visibility before it.
fn is_out_of_line_module(line: &str) -> bool {
    let rest = if let Some(after) = line.strip_prefix("pub(") {
        match after.find(") ") {
            Some(close) => &after[close + 2..],
            None => return false,
        }
    } else {
        line.strip_prefix("pub ").unwrap_or(line)
    };
    rest.strip_prefix("mod ")
        .and_then(|r| r.strip_suffix(';'))
        .is_some_and(|name| {
            !name.is_empty() && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        })
}

/// The heap algorithm's crate, `talc` (milestone 784 (reuse what the tree wrote), item d), as
/// vendored with its upstream fix (`vendor/talc.pin`). std cannot depend on a crates.io crate that
/// lacks a `rustc-dep-of-std` feature, so its core is generated in as `sys/alloc/nife/talc/`, from
/// the same tree `[patch.crates-io]` builds `memory_region_heap` against.
pub(super) const TALC: &str = "talc";

/// Where that tree is; the farm's stamp hashes it too.
pub(super) fn talc_source_dir() -> PathBuf {
    workspace_root().join("vendor").join(TALC)
}

/// The vendored version, from its pin, for the generated file's header.
fn talc_version() -> Option<String> {
    let pin = std::fs::read_to_string(workspace_root().join("vendor/talc.pin")).ok()?;
    pin.lines()
        .find_map(|l| l.strip_prefix("version = "))
        .map(|v| v.trim().to_string())
}

/// The module paths `talc` names as `crate::`, which inside std are this one's.
const TALC_IN_STD: &str = "crate::sys::alloc::nife::talc::";

/// The submodules of `talc`'s `source` that std leaves out: each implements a `Source` on
/// `allocator_api2` or `GlobalAlloc`, and std's heap uses `Manual`, which `source/mod.rs` itself
/// defines. Each line must be found exactly once, so an upstream change to that module stops the
/// generation instead of passing through unread.
const TALC_SOURCE_DROPPED: [&str; 6] = [
    "mod allocator;",
    "mod claim;",
    "mod global_alloc;",
    "pub use allocator::AllocatorSource;",
    "pub use claim::Claim;",
    "pub use global_alloc::GlobalAllocSource;",
];

/// One `talc` file as std builds it: `crate::` becomes [`TALC_IN_STD`], every `feature = "x"`
/// becomes `any()` (std has none of talc's features, and each is off in `user_mode_runtime`
/// too), and `# Example` sections go as they do for every generated file.
pub(super) fn talc_for_std(text: &str) -> String {
    let mut out = text.replace("crate::", TALC_IN_STD);
    while let Some(at) = out.find("feature = \"") {
        let close =
            at + "feature = \"".len() + out[at + "feature = \"".len()..].find('"').unwrap_or(0);
        out.replace_range(at..=close, "any()");
    }
    format!("{}\n", strip_doc_examples(&out).trim_end())
}

/// **Generate `talc`'s core into std** as `sys/alloc/nife/talc/`: `base/` whole, `node.rs`,
/// `ptr_utils.rs` and `source/mod.rs` without [`TALC_SOURCE_DROPPED`], file for file, so a reader
/// can diff each against the published crate. The module root is written here: it declares those
/// four and copies `min_first_heap_size` from `lib.rs`, the one item of the root the heap uses.
/// `lib.rs`'s other items are `lock_api`'s and `allocator_api2`'s wrappers, which std has no use for.
pub(super) fn std_generate_talc() -> bool {
    let Some(version) = talc_version() else {
        eprintln!("std-src: vendor/talc.pin names no version");
        return false;
    };
    let src = talc_source_dir().join("src");
    let dst = farm_std_src().join("sys/alloc/nife/talc");
    let mut files = Vec::new();
    collect_files(&src.join("base"), &mut files);
    files.retain(|f| f.extension().is_some_and(|e| e == "rs")); // `base/INTERNALS.md` is prose
    files.extend(["node.rs", "ptr_utils.rs", "source/mod.rs"].map(|f| src.join(f)));
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            eprintln!("std-src: cannot read {}", file.display());
            return false;
        };
        let rel = file.strip_prefix(&src).unwrap_or(&file);
        let mut text = text;
        if rel == Path::new("source/mod.rs") {
            for line in TALC_SOURCE_DROPPED {
                if text.lines().filter(|l| *l == line).count() != 1 {
                    eprintln!(
                        "std-src: {TALC} {version}'s source/mod.rs no longer has `{line}` once"
                    );
                    return false;
                }
            }
            text = text
                .lines()
                .filter(|l| !TALC_SOURCE_DROPPED.contains(l))
                .collect::<Vec<_>>()
                .join("\n");
        }
        if !write_generated(&dst.join(rel), &talc_for_std(&text)) {
            return false;
        }
    }
    let lib = std::fs::read_to_string(src.join("lib.rs")).unwrap_or_default();
    let Some(start) = lib.find("pub const fn min_first_heap_size") else {
        eprintln!("std-src: {TALC} {version}'s lib.rs has no `min_first_heap_size`");
        return false;
    };
    let len = lib[start..].find("\n}\n").map_or(0, |n| n + 2);
    let root = format!(
        "//! `{TALC}` {version}'s core, generated by `cargo xtask std-src` from `vendor/talc`. Do not\n\
         //! edit: change the vendored tree, and read the regenerated diff.\n\n\
         pub(crate) mod base;\nmod node;\nmod ptr_utils;\npub(crate) mod source;\n\n{}",
        &lib[start..start + len]
    );
    len > 0 && write_generated(&dst.join("mod.rs"), &talc_for_std(&root))
}

/// Write one generated file, making its directory.
fn write_generated(path: &Path, body: &str) -> bool {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, body)
        .map_err(|e| eprintln!("std-src: cannot write {}: {e}", path.display()))
        .is_ok()
}
