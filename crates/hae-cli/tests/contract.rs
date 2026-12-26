//! CLI options, environment variables and exit codes frozen by
//! docs/compatibility.md.

use std::process::{Command, Output};

fn hae(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hae"))
        .args(args)
        .output()
        .expect("run hae")
}

#[test]
fn documented_options_and_environment_variables_are_offered() {
    let help = |mode: &str| String::from_utf8(hae(&[mode, "--help"]).stdout).unwrap();
    for (mode, options) in [
        ("script", &["--input-root", "--output-root"][..]),
        (
            "run",
            &[
                "--input-root",
                "--output-root",
                "--command",
                "--params",
                "--expected-version",
                "--dry-run",
            ],
        ),
    ] {
        let text = help(mode);
        for name in options {
            assert!(text.contains(name), "`hae {mode}` lost {name}");
        }
        for name in [
            "HAE_RHWP",
            "HAE_BWRAP",
            "HAE_FONT_DIR",
            "HAE_RASTER",
            "HAE_RENDERER_DISCOVERY",
        ] {
            assert!(text.contains(name), "`hae {mode} --help` lost {name}");
        }
    }
}

#[test]
fn exit_codes() {
    // 0: every command succeeded, 1: a command was refused, 2: unusable input.
    for (args, code) in [
        (&["run", "--command", "command.list"][..], 0),
        (&["run", "--command", "command-list"], 0),
        (&["run", "--command", "no.such"], 1),
        (&["run", "--command", "history.undo"], 1),
        (&["run", "--command", "command.list", "--params", "{"], 2),
        (&["run"], 2),
        (&["script", "/nonexistent/script.json"], 2),
    ] {
        assert_eq!(hae(args).status.code(), Some(code), "{args:?}");
    }
}
