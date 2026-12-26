//! Cross-check hae-verify against the 30 independent mutation cases generated
//! by `tests/oracle/mutations.py` (plan tasks 1-13 & 1-14).

use hae_diag::{Code, Limits};
use hae_verify::{verify_archive, Alignment, LineSpacing, LineSpacingKind, VerifyOperation};
use hae_zip::Archive;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// A working Python 3 interpreter for the independent oracle scripts.
///
/// `HAE_PYTHON` is authoritative: when it is set it must name a Python 3
/// interpreter (one path argument, never split on spaces) and it is never
/// silently replaced by another one; if it is unusable the test fails and says
/// so. Without it, try `python3`, `python` and, on Windows, the `py -3`
/// launcher. Every candidate must pass a probe run under `-I`, which rejects
/// the Windows Store alias stubs (they print a hint and exit non-zero instead
/// of starting Python) and Python 2. The result is cached per test process.
/// The returned command enables UTF-8 explicitly: callers add `-I` and the
/// script, so the isolation of every oracle run is unchanged. If nothing
/// works the test fails; it is never skipped.
fn python() -> Command {
    use std::ffi::{OsStr, OsString};
    use std::process::Stdio;
    use std::sync::OnceLock;

    struct Interpreter {
        program: OsString,
        args: &'static [&'static str],
    }
    const NO_ARGS: &[&str] = &[];
    const PY_LAUNCHER_ARGS: &[&str] = &["-3"];
    const MARKER: &str = "hae-python3-ok";
    const PROBE: &str =
        "import sys; sys.exit(1) if sys.version_info[0] != 3 else print('hae-python3-ok')";

    fn probe(program: &OsStr, args: &[&str]) -> Result<(), String> {
        let out = Command::new(program)
            .args(args)
            .args(["-I", "-X", "utf8", "-c", PROBE])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("could not be started: {e}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if out.status.success() && stdout.trim() == MARKER {
            return Ok(());
        }
        let shorten = |bytes: &str| bytes.trim().chars().take(200).collect::<String>();
        Err(format!(
            "is not a working Python 3 interpreter (exit {}; stdout {:?}; stderr {:?})",
            out.status,
            shorten(&stdout),
            shorten(&String::from_utf8_lossy(&out.stderr))
        ))
    }

    fn detect() -> Result<Interpreter, String> {
        if let Some(explicit) = std::env::var_os("HAE_PYTHON") {
            return match probe(&explicit, NO_ARGS) {
                Ok(()) => Ok(Interpreter {
                    program: explicit,
                    args: NO_ARGS,
                }),
                Err(why) => Err(format!(
                    "HAE_PYTHON={explicit:?} {why}; HAE_PYTHON is authoritative, so no other \
                     interpreter was tried. Point it at a working Python 3 or unset it"
                )),
            };
        }
        let mut candidates: Vec<(&str, &'static [&'static str])> =
            vec![("python3", NO_ARGS), ("python", NO_ARGS)];
        if cfg!(windows) {
            candidates.push(("py", PY_LAUNCHER_ARGS));
        }
        let mut tried = Vec::new();
        for (program, args) in candidates {
            match probe(OsStr::new(program), args) {
                Ok(()) => {
                    return Ok(Interpreter {
                        program: program.into(),
                        args,
                    })
                }
                Err(why) => tried.push(format!("`{program} {}` {why}", args.join(" "))),
            }
        }
        Err(format!(
            "Python 3 not found; install it or set HAE_PYTHON to a working interpreter. Tried: {}",
            tried.join("; ")
        ))
    }

    static PYTHON: OnceLock<Result<Interpreter, String>> = OnceLock::new();
    match PYTHON.get_or_init(detect) {
        Ok(found) => {
            let mut command = Command::new(&found.program);
            command.args(found.args).args(["-X", "utf8"]);
            command
        }
        Err(message) => panic!("{message}"),
    }
}

#[test]
fn isolated_oracle_interpreter_emits_utf8_for_korean_and_emoji() {
    let output = python()
        .args([
            "-I",
            "-c",
            "import sys; sys.stdout.write('한글 😀'); assert sys.stdout.encoding.lower().replace('-', '') == 'utf8'",
        ])
        .env("PYTHONIOENCODING", "ascii")
        .output()
        .expect("run isolated Python with an explicit UTF-8 mode");
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "한글 😀");
}

fn parse_oracle_op(op: &Value, candidate: &Archive) -> VerifyOperation {
    let kind = op["op"].as_str().unwrap();
    if kind == "text.replaceAll" {
        return VerifyOperation::TextReplaceAll {
            find: op["find"].as_str().unwrap().to_string(),
            replacement: op["text"].as_str().unwrap().to_string(),
            scope: op.get("scope").map(|s| hae_verify::VerifyScope {
                entry: s["entry"].as_str().unwrap().to_string(),
                path: serde_json::from_value(s["path"].clone()).unwrap(),
            }),
            max_matches: op["maxMatches"].as_u64().unwrap_or(1000) as usize,
        };
    }
    let entry = op["entry"].as_str().unwrap().to_string();
    let path: Vec<usize> = op["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as usize)
        .collect();
    match kind {
        "text.replace" => {
            let start = op["range"]["start"].as_u64().unwrap() as usize;
            let end = op["range"]["end"].as_u64().unwrap() as usize;
            let replacement = op["text"].as_str().unwrap().to_string();
            VerifyOperation::TextReplace {
                entry,
                path,
                range: Some(start..end),
                replacement,
                preserve: op["controls"] == "preserve",
                insert_at: None,
                controls_placement: Default::default(),
            }
        }
        "cell.setText" if op.get("paragraphs").is_some() => VerifyOperation::CellSetParagraphs {
            entry,
            path,
            paragraphs: serde_json::from_value(op["paragraphs"].clone()).unwrap(),
            preserve: op["controls"] == "preserve",
            allow_paragraph_count_change: op
                .get("allowParagraphCountChange")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            paragraph_sources: op
                .get("paragraphSources")
                .map(|v| serde_json::from_value(v.clone()).unwrap()),
        },
        "cell.setText" => VerifyOperation::CellSetText {
            entry,
            path,
            text: op["text"].as_str().unwrap().to_string(),
            preserve: op["controls"] == "preserve",
        },
        "paragraph.format" => {
            let alignment = op["alignment"].as_str().map(|s| match s {
                "left" => Alignment::Left,
                "right" => Alignment::Right,
                "center" => Alignment::Center,
                "justify" => Alignment::Justify,
                "distribute" => Alignment::Distribute,
                "distribute_space" => Alignment::DistributeSpace,
                other => panic!("unexpected alignment {other}"),
            });
            let line_spacing = op["lineSpacingPercent"].as_u64().map(|v| LineSpacing {
                kind: LineSpacingKind::Percent,
                value: v as u32,
            });
            VerifyOperation::ParagraphFormat {
                entry,
                path,
                alignment,
                line_spacing,
                keep_with_next: op["keepWithNext"].as_bool(),
                keep_lines: op["keepLines"].as_bool(),
                widow_orphan: op["widowOrphan"].as_bool(),
                page_break_before: op["pageBreakBefore"].as_bool(),
                margins: Default::default(),
            }
        }
        "image.replace" => {
            // Decode the expected new PNG from the fixture's base64 or use the fixed fixture PNG
            let _ = candidate;
            let py = python()
                .args([
                    "-I",
                    "-c",
                    &format!(
                        "import base64, sys; sys.stdout.buffer.write(base64.b64decode({:?}))",
                        op["image"]["base64"].as_str().unwrap()
                    ),
                ])
                .output()
                .unwrap();
            assert!(py.status.success());
            VerifyOperation::ImageReplace {
                entry,
                path,
                bytes: py.stdout,
            }
        }
        other => panic!("unexpected op {other}"),
    }
}

#[test]
fn hae_verify_rejects_all_30_independent_oracle_mutations() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out_dir = std::env::temp_dir().join(format!("hae-oracle-mut-{}", std::process::id()));
    let _ = fs::remove_dir_all(&out_dir);
    let status = python()
        .arg("-I")
        .arg(repo_root.join("tests/oracle/mutations.py"))
        .arg(&out_dir)
        .status()
        .unwrap();
    assert!(status.success());

    let manifest: Value =
        serde_json::from_slice(&fs::read(out_dir.join("manifest.json")).unwrap()).unwrap();
    let cases = manifest["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 30);

    let limits = Limits::default();
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let orig_bytes =
            fs::read(out_dir.join(c["files"]["original.hwpx"]["file"].as_str().unwrap())).unwrap();
        let cand_bytes =
            fs::read(out_dir.join(c["files"]["candidate.hwpx"]["file"].as_str().unwrap())).unwrap();
        let req_json: Value = serde_json::from_slice(
            &fs::read(out_dir.join(c["files"]["request.json"]["file"].as_str().unwrap())).unwrap(),
        )
        .unwrap();
        let orig_arch = Archive::open(orig_bytes, &limits).unwrap();
        let cand_arch = Archive::open(cand_bytes.clone(), &limits).unwrap();
        let ops: Vec<VerifyOperation> = req_json["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| parse_oracle_op(o, &cand_arch))
            .collect();
        let res = verify_archive(&orig_arch, &cand_bytes, &ops, &limits);
        assert!(
            res.is_err(),
            "oracle mutation case '{name}' should be rejected by hae-verify, got: {res:?}"
        );
        assert_eq!(res.unwrap_err().code(), Code::VerifyFailed, "{name}");
    }
    let _ = fs::remove_dir_all(&out_dir);
}

#[test]
fn v02_independent_python_candidates_pass_and_all_mutants_fail() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = std::env::temp_dir().join(format!("hae-v02-oracle-{}", std::process::id()));
    let status = python()
        .arg("-I")
        .arg(root.join("tests/oracle/fixtures_v02.py"))
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success());
    let cases: Value =
        serde_json::from_slice(&fs::read(out.join("v02-manifest.json")).unwrap()).unwrap();
    let limits = Limits::default();
    let mut rejected = 0;
    for row in cases.as_array().unwrap() {
        let kind = row["kind"].as_str().unwrap();
        let original = Archive::open(
            fs::read(out.join(format!("{kind}.original.hwpx"))).unwrap(),
            &limits,
        )
        .unwrap();
        let bytes = fs::read(out.join(format!("{kind}.valid.hwpx"))).unwrap();
        let candidate = Archive::open(bytes.clone(), &limits).unwrap();
        let request: Value =
            serde_json::from_slice(&fs::read(out.join(format!("{kind}.request.json"))).unwrap())
                .unwrap();
        let ops: Vec<_> = request["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| parse_oracle_op(o, &candidate))
            .collect();
        let valid = verify_archive(&original, &bytes, &ops, &limits);
        assert!(valid.is_ok(), "{kind}: {valid:?}");
        for name in row["mutants"].as_array().unwrap() {
            let result = verify_archive(
                &original,
                &fs::read(out.join(name.as_str().unwrap())).unwrap(),
                &ops,
                &limits,
            );
            assert!(result.is_err(), "accepted mutation {name}");
            rejected += 1;
        }
    }
    // 14 earlier mutants + 11 whole-document and 5 scoped replaceAll mutants.
    assert_eq!(rejected, 30);
    fs::remove_dir_all(out).unwrap();
}
