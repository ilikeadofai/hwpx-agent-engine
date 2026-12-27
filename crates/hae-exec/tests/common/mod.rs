//! Shared test-side path helpers.
//!
//! The engine accepts only plain absolute roots: on Windows that means a
//! drive-letter path such as `C:\work`, never the extended-length form that
//! `std::fs::canonicalize` returns (`\\?\C:\work`) and never a UNC or device
//! path. Product code must not normalize those forms away. Tests still have to
//! canonicalize a root they created (or a tracked fixture directory) so that
//! symlinks, junctions, and non-canonical separators cannot leak into the
//! product path checks. This module is the only place that performs that
//! conversion, and it accepts nothing except a canonical drive root.

#![allow(dead_code)]

pub mod rng;

use std::path::{Path, PathBuf};

/// Convert the canonical extended-length drive form `\\?\C:\…` to the plain
/// `C:\…` form. The drive letter, colon, and separator are checked as UTF-16
/// code units before the prefix is removed; the remaining path is copied as an
/// `OsString`, so Unicode and non-UTF-8-representable Windows file names are
/// retained. UNC (`\\?\UNC\…`), device (`\\?\Volume{…}`, `\\.\…`), and every
/// other form return `None`.
#[cfg(windows)]
pub(super) fn strip_drive_verbatim(path: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Component, Prefix};

    const VERBATIM: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();

    // `Prefix::VerbatimDisk` is the parsed form of `\\?\C:`. Check both the
    // parse and the raw UTF-16 shape so a different prefix kind cannot slip
    // through, then validate the drive letter without a lossy u16-as-u8 cast.
    let letter = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(letter) => letter,
            _ => return None,
        },
        _ => return None,
    };
    let drive = *wide.get(4)?;
    let drive_u8 = u8::try_from(drive).ok()?;
    // Rust normalizes a parsed drive letter to uppercase. Retain the raw
    // spelling in the output, while comparing the parsed letter case-folded.
    if !drive_u8.is_ascii_alphabetic() || !letter.eq_ignore_ascii_case(&drive_u8) {
        return None;
    }
    if wide.get(0..4) != Some(VERBATIM.as_slice())
        || wide.get(5) != Some(&(b':' as u16))
        || wide.get(6) != Some(&(b'\\' as u16))
    {
        return None;
    }

    // Keep the trusted drive root and strip only the verbatim prefix.
    Some(PathBuf::from(std::ffi::OsString::from_wide(&wide[4..])))
}

/// Accept an already plain drive root (defensive for platforms/versions where
/// canonicalize does not add the verbatim prefix) and reject every other
/// non-drive form.
#[cfg(windows)]
fn canonical_drive_root(canonical: &Path) -> PathBuf {
    use std::path::{Component, Prefix};

    match canonical.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(_) => strip_drive_verbatim(canonical).unwrap_or_else(|| {
                panic!(
                    "test root {} has an invalid verbatim drive form",
                    canonical.display()
                )
            }),
            Prefix::Disk(_) => {
                if matches!(canonical.components().nth(1), Some(Component::RootDir)) {
                    canonical.to_path_buf()
                } else {
                    panic!(
                        "test root {} is drive-relative; the engine accepts only absolute drive-letter paths",
                        canonical.display()
                    )
                }
            }
            other => panic!(
                "test root {} is a {other:?} path; the engine accepts only plain drive-letter paths",
                canonical.display()
            ),
        },
        _ => panic!(
            "test root {} is not an absolute drive path; the engine accepts only plain drive-letter paths",
            canonical.display()
        ),
    }
}

/// Canonicalize a root that the test itself created, or a tracked fixture
/// directory under `tests/fixtures`. Never call this with arbitrary product
/// input or a user document.
///
/// On Windows the engine accepts only `C:\...`, so the canonical drive form is
/// converted. On Unix canonicalization already yields the only accepted shape.
pub fn plain_root(root: &Path) -> PathBuf {
    let canonical = root
        .canonicalize()
        .unwrap_or_else(|e| panic!("test root {}: {e}", root.display()));
    #[cfg(windows)]
    {
        canonical_drive_root(&canonical)
    }
    #[cfg(not(windows))]
    {
        canonical
    }
}

/// Create a fresh test-owned directory under the platform temp directory and
/// return its canonical plain-form path. The caller owns cleanup.
pub fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(hae_model::new_id(tag).unwrap());
    std::fs::create_dir_all(&path).unwrap();
    plain_root(&path)
}

/// Resolve a repository-relative tracked fixture path. `rel` must be under
/// `tests/fixtures`; only tracked public/synthetic fixtures may be opened.
pub fn fixture(rel: &str) -> PathBuf {
    let rel = Path::new(rel);
    let suffix = rel.strip_prefix("tests/fixtures").unwrap_or_else(|_| {
        panic!(
            "fixture path must be under tests/fixtures: {}",
            rel.display()
        )
    });
    let fixtures = plain_root(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures"));
    let mut path = fixtures;
    // Push normal components individually so Windows inserts native separators
    // instead of retaining the forward slashes from the repository spelling.
    for component in suffix.components() {
        match component {
            std::path::Component::Normal(name) => path.push(name),
            _ => panic!(
                "fixture path must stay under tests/fixtures: {}",
                rel.display()
            ),
        }
    }
    assert!(
        path.exists(),
        "tracked fixture is missing from the checkout: {}",
        path.display()
    );
    path
}
