//! Locate the raw embedded-IPADIC component files exported by `lindera-ipadic`'s build script.
//!
//! `lindera` 7.4.2 builds the embedded dictionary from nine component files (`dict.trie`,
//! `dict.valsidx`, …, `metadata.json`) and exposes them to `lindera-ipadic` through
//! `include_bytes!` in its private `embedded` module. A loaded `lindera_dictionary::Dictionary`
//! exposes public accessors for most components, but not for the raw `dict.trie` /
//! `dict.valsidx` bytes, which the packaging path (`extract_components`) needs to rebuild a
//! distributable container.
//!
//! Under the `embed-ipadic` feature, `lindera-ipadic`'s build script has already exported those
//! files to its own `OUT_DIR/lindera-ipadic/` beside this crate's build-script `OUT_DIR`. We
//! locate that export (matching its `metadata.json` `lindera_version` to the dependency in the
//! graph so stale target directories are ignored) and pass its path to the crate as
//! `TZLINT_IPADIC_RAW_DIR` so the `embed-ipadic` packaging tests/example can `include_bytes!` the
//! two raw prefix blobs. This runs only when `embed-ipadic` is enabled; normal builds do not read
//! or copy any dictionary.

use std::error::Error;
#[cfg(feature = "embed-ipadic")]
use std::path::{Path, PathBuf};

#[cfg(feature = "embed-ipadic")]
use tzlint_core::io::{EntryKind, Host, NativeHost};

#[cfg(feature = "embed-ipadic")]
const COMPONENT_FILES: [&str; 9] = [
    "metadata.json",
    "dict.trie",
    "dict.valsidx",
    "dict.vals",
    "dict.wordsidx",
    "dict.words",
    "matrix.mtx",
    "char_def.bin",
    "unk.bin",
];

#[cfg(not(feature = "embed-ipadic"))]
fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-env-changed=LINDERA_BUILD_DICTIONARY_CACHE_DIR");
    Ok(())
}

#[cfg(feature = "embed-ipadic")]
fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-env-changed=LINDERA_BUILD_DICTIONARY_CACHE_DIR");

    // Keep the build-dependency in use so Cargo builds it (and runs its build script) before this
    // crate's build script, and use its version to select the matching export.
    let expected_version = lindera_ipadic::get_version();
    let _ = lindera_ipadic::DICTIONARY_NAME;

    let out_dir = PathBuf::from(
        std::env::var_os("OUT_DIR").ok_or("OUT_DIR environment variable is not set")?,
    );
    // `OUT_DIR` is `<target>/<profile>/build/<this-package>[-]<hash>/out` for native builds, or
    // `<target>/<triple>/<profile>/build/<this-package>[-]<hash>/out` when `--target` is passed.
    // Because `lindera-ipadic` is a build-dependency, Cargo places its build-script output under
    // the host `<target>/<profile>/build` directory even during cross-target builds, so search
    // both the target `build` dir and the host `build` dir when `--target` is active.
    let build_dirs = candidate_build_dirs(&out_dir)?;

    let host = NativeHost;
    let mut candidates = Vec::new();
    for build_dir in &build_dirs {
        collect_export_candidates(&host, build_dir, expected_version, &mut candidates)?;
    }
    candidates.sort();
    candidates.dedup();
    let dict_dir = candidates
        .first()
        .ok_or("embed-ipadic is enabled but lindera-ipadic's exported dictionary was not found")?;
    let dict_dir = dict_dir
        .to_str()
        .ok_or("lindera-ipadic output path is not valid UTF-8")?;

    println!("cargo:rustc-env=TZLINT_IPADIC_RAW_DIR={dict_dir}");
    for file in COMPONENT_FILES {
        println!(
            "cargo:rerun-if-changed={}",
            Path::new(dict_dir).join(file).display()
        );
    }
    Ok(())
}

#[cfg(feature = "embed-ipadic")]
fn candidate_build_dirs(out_dir: &Path) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let build_dir = out_dir
        .ancestors()
        .skip(1)
        .find(|path| path.file_name().is_some_and(|name| name == "build"))
        .ok_or("could not determine Cargo's build-script output directory")?
        .to_path_buf();

    let mut dirs = vec![build_dir.clone()];
    // Cross-target layout: `<target>/<triple>/<profile>/build`.
    if let (Some(target_triple), Some(profile_dir)) =
        (std::env::var_os("TARGET"), build_dir.parent())
        && let Some(triple_dir) = profile_dir.parent()
        && triple_dir.file_name() == Some(target_triple.as_os_str())
        && let (Some(target_root), Some(profile_name)) =
            (triple_dir.parent(), profile_dir.file_name())
    {
        let host_build_dir = target_root.join(profile_name).join("build");
        if host_build_dir != build_dir {
            dirs.push(host_build_dir);
        }
    }
    Ok(dirs)
}

#[cfg(feature = "embed-ipadic")]
fn collect_export_candidates(
    host: &NativeHost,
    build_dir: &Path,
    expected_version: &str,
    candidates: &mut Vec<PathBuf>,
) -> Result<(), Box<dyn Error>> {
    if !host.exists(build_dir) {
        return Ok(());
    }
    for entry in host.list_dir(build_dir).map_err(|e| e.to_string())? {
        if entry.kind != EntryKind::Dir {
            continue;
        }
        if entry.name == "lindera-ipadic" {
            // Cargo 1.9x+ layout: build/lindera-ipadic/<hash>/out/lindera-ipadic.
            let package_dir = build_dir.join(&entry.name);
            for hash_entry in host.list_dir(&package_dir).map_err(|e| e.to_string())? {
                if hash_entry.kind != EntryKind::Dir {
                    continue;
                }
                let dict_dir = package_dir
                    .join(&hash_entry.name)
                    .join("out")
                    .join("lindera-ipadic");
                if is_matching_export(host, &dict_dir, expected_version) {
                    candidates.push(dict_dir);
                }
            }
        } else if entry.name.starts_with("lindera-ipadic-") {
            // Older layout: build/lindera-ipadic-<hash>/out/lindera-ipadic.
            let dict_dir = build_dir
                .join(&entry.name)
                .join("out")
                .join("lindera-ipadic");
            if is_matching_export(host, &dict_dir, expected_version) {
                candidates.push(dict_dir);
            }
        }
    }
    Ok(())
}

#[cfg(feature = "embed-ipadic")]
fn is_matching_export(host: &NativeHost, dir: &Path, expected_version: &str) -> bool {
    COMPONENT_FILES
        .iter()
        .all(|file| host.exists(&dir.join(file)))
        && metadata_has_lindera_version(host, dir, expected_version)
}

/// Whether `metadata.json` records `lindera_version == expected_version`.
///
/// The built metadata is JSON; stripping whitespace keeps the check independent of pretty- vs
/// compact-printing. The fallback returns `false` on a read/UTF-8 failure, so a malformed or
/// unreadable stale export is never selected.
#[cfg(feature = "embed-ipadic")]
fn metadata_has_lindera_version(host: &NativeHost, dir: &Path, expected_version: &str) -> bool {
    let Ok(metadata) = host.read_to_string(&dir.join("metadata.json"), 1024 * 1024) else {
        return false;
    };
    let compact: String = metadata.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains(&format!("\"lindera_version\":\"{expected_version}\""))
}
