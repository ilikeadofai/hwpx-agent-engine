//! Guard for the test-side path convention.
//!
//! The product accepts only plain absolute roots. On Windows,
//! `std::fs::canonicalize` returns `\\?\C:\…`, so a test that passes its
//! canonical result directly to `SessionExecutor`/`IoRoots` is rejected before
//! any assertion runs. `common::plain_root` performs the one allowed
//! conversion for test-created roots and tracked fixture directories. These
//! tests also prove the product still rejects the raw verbatim form; the
//! helper must never widen the product policy.

mod common;

use hae_diag::Limits;
use hae_exec::SessionExecutor;
use hae_project::IoRoots;

#[cfg(windows)]
#[test]
fn drive_conversion_preserves_spelling_and_unicode_and_rejects_other_prefixes() {
    use std::path::{Path, PathBuf};

    for (raw, plain) in [
        (r"\\?\c:\한글\fixture", r"c:\한글\fixture"),
        (r"\\?\C:\한글\fixture", r"C:\한글\fixture"),
    ] {
        assert_eq!(
            common::strip_drive_verbatim(Path::new(raw)),
            Some(PathBuf::from(plain))
        );
    }
    for raw in [
        r"\\?\UNC\server\share",
        r"\\?\Volume{not-a-drive}\fixture",
        r"\\.\C:\fixture",
        r"\\?\c:relative",
        r"\\?\한:\fixture",
    ] {
        assert_eq!(common::strip_drive_verbatim(Path::new(raw)), None);
    }
}

#[test]
fn test_created_root_is_plain_and_accepted_by_io_roots_and_session_executor() {
    let dir = common::temp_dir("hae-path-policy-");
    assert!(
        dir.is_dir(),
        "test root is not a directory: {}",
        dir.display()
    );

    // `plain_root` is idempotent for a root it produced, including the
    // Windows round trip plain -> canonical verbatim -> plain.
    assert_eq!(
        common::plain_root(&dir),
        dir,
        "plain_root changed an already-plain test root"
    );

    IoRoots::new(&dir, &dir, Limits::default())
        .unwrap_or_else(|e| panic!("IoRoots::new rejected {}: {e:?}", dir.display()));
    SessionExecutor::new(&dir, &dir, Limits::default())
        .unwrap_or_else(|e| panic!("SessionExecutor::new rejected {}: {e:?}", dir.display()));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn tracked_fixture_root_is_plain_and_accepted_by_io_roots_and_session_executor() {
    let corpus = common::fixture("tests/fixtures/corpus");
    assert!(
        corpus.is_dir(),
        "corpus fixture is missing: {}",
        corpus.display()
    );

    assert_eq!(
        common::plain_root(&corpus),
        corpus,
        "plain_root changed an already-plain fixture root"
    );

    IoRoots::new(&corpus, &corpus, Limits::default())
        .unwrap_or_else(|e| panic!("IoRoots::new rejected {}: {e:?}", corpus.display()));
    SessionExecutor::new(&corpus, &corpus, Limits::default())
        .unwrap_or_else(|e| panic!("SessionExecutor::new rejected {}: {e:?}", corpus.display()));
}

#[test]
fn nested_fixture_path_uses_native_separators_and_opens_in_the_engine() {
    let fixture = common::fixture("tests/fixtures/editing/section.hwpx");
    #[cfg(windows)]
    assert!(!fixture.as_os_str().to_string_lossy().contains('/'));
    let output = common::temp_dir("hae-nested-fixture-policy-");
    let root = fixture.parent().unwrap();
    IoRoots::new(root, &output, Limits::default()).unwrap();
    let mut exec = SessionExecutor::new(root, &output, Limits::default()).unwrap();
    let opened = exec.call(
        "document.open",
        serde_json::json!({ "path": fixture }),
        None,
        false,
    );
    assert!(opened.ok, "{:?}", opened.diagnostics);
    drop(exec);
    std::fs::remove_dir_all(output).unwrap();
}

/// The root used when `--input-root`/`--output-root` are omitted must be one the
/// product accepts on every platform, and must stay `/tmp` outside Windows.
#[test]
fn default_root_is_accepted_by_io_roots_and_session_executor() {
    let root = hae_exec::default_root();
    #[cfg(not(windows))]
    assert_eq!(root, std::path::Path::new("/tmp"));
    #[cfg(windows)]
    assert_eq!(
        root,
        common::plain_root(&std::env::temp_dir()),
        "the Windows default must be the system temp directory"
    );
    IoRoots::new(&root, &root, Limits::default())
        .unwrap_or_else(|e| panic!("IoRoots::new rejected {}: {e:?}", root.display()));
    SessionExecutor::new(&root, &root, Limits::default())
        .unwrap_or_else(|e| panic!("SessionExecutor::new rejected {}: {e:?}", root.display()));
}

/// The helper is a test-portability fix, not a product-policy change. On
/// Windows the same test-created root in raw canonical (verbatim) form must
/// still be rejected by both product entry points.
#[cfg(windows)]
#[test]
fn verbatim_canonical_root_is_still_rejected_by_the_product() {
    use hae_diag::Code;

    fn rejection_code<T>(result: hae_diag::Result<T>, what: &str, path: &std::path::Path) -> Code {
        match result {
            Ok(_) => panic!(
                "{what} unexpectedly accepted the verbatim root {}",
                path.display()
            ),
            Err(error) => error.code(),
        }
    }

    let dir = common::temp_dir("hae-path-policy-verbatim-");
    let verbatim = dir.canonicalize().unwrap();
    assert!(
        verbatim.to_string_lossy().starts_with(r"\\?\"),
        "canonicalize did not produce the expected Windows verbatim form: {}",
        verbatim.display()
    );

    let io_code = rejection_code(
        IoRoots::new(&verbatim, &verbatim, Limits::default()),
        "IoRoots::new",
        &verbatim,
    );
    assert_eq!(io_code, Code::PathNotAllowed);

    let session_code = rejection_code(
        SessionExecutor::new(&verbatim, &verbatim, Limits::default()),
        "SessionExecutor::new",
        &verbatim,
    );
    assert_eq!(session_code, Code::PathNotAllowed);

    std::fs::remove_dir_all(&dir).unwrap();
}
