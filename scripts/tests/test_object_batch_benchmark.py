"""Unit tests for scripts/benchmark_object_batch.py.

These tests need no installed ``hae`` binary and never touch the repo evidence
tree. They cover argument validation, manifest enforcement, the live byte-bounded
child capture, PNG determinism, and the pure expectation helpers.

Run:
    python3 -m unittest discover -s scripts/tests
    python3 scripts/tests/test_object_batch_benchmark.py
"""
from __future__ import annotations

import importlib.util
import json
import math
import os
import signal
import struct
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

MODULE_PATH = Path(__file__).resolve().parents[1] / "benchmark_object_batch.py"
_spec = importlib.util.spec_from_file_location("benchmark_object_batch", MODULE_PATH)
bench = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bench)


class ParseCountsTests(unittest.TestCase):
    def test_valid(self):
        self.assertEqual(bench.parse_counts("1,6,24"), [1, 6, 24])
        self.assertEqual(bench.parse_counts(" 3 "), [3])

    def test_empty(self):
        for text in ("", " ", ","):
            with self.assertRaises(ValueError):
                bench.parse_counts(text)

    def test_empty_entry(self):
        with self.assertRaises(ValueError):
            bench.parse_counts("1,,2")
        with self.assertRaises(ValueError):
            bench.parse_counts("1,")

    def test_non_integer(self):
        with self.assertRaises(ValueError):
            bench.parse_counts("abc")

    def test_nonpositive(self):
        for text in ("0", "-1", "1,-2"):
            with self.assertRaises(ValueError):
                bench.parse_counts(text)

    def test_duplicate(self):
        with self.assertRaises(ValueError):
            bench.parse_counts("1,1")
        with self.assertRaises(ValueError):
            bench.parse_counts("6,24,6")


class ValidateParametersTests(unittest.TestCase):
    def _ok(self, **overrides):
        params = dict(counts=[1, 6, 24], paragraph_count=60, png_side=32,
                      timeout=120.0, repeats=1, output_limit=1 << 20)
        params.update(overrides)
        bench.validate_parameters(**params)

    def test_accepts_defaults(self):
        self._ok()

    def test_repeats_must_be_positive(self):
        for value in (0, -1):
            with self.assertRaises(ValueError):
                self._ok(repeats=value)

    def test_paragraph_count_must_be_positive(self):
        for value in (0, -3):
            with self.assertRaises(ValueError):
                self._ok(paragraph_count=value)

    def test_png_side_must_be_positive(self):
        with self.assertRaises(ValueError):
            self._ok(png_side=0)

    def test_timeout_must_be_finite_positive(self):
        for value in (0.0, -1.0, float("nan"), float("inf")):
            with self.assertRaises(ValueError):
                self._ok(timeout=value)

    def test_output_limit_must_be_positive(self):
        with self.assertRaises(ValueError):
            self._ok(output_limit=0)

    def test_count_cannot_exceed_anchors(self):
        with self.assertRaises(ValueError):
            self._ok(counts=[1, 61], paragraph_count=60)

    def test_count_equal_to_anchors_is_allowed(self):
        self._ok(counts=[60], paragraph_count=60)


class PngTests(unittest.TestCase):
    def test_deterministic_and_valid(self):
        first = bench.synth_png(4)
        second = bench.synth_png(4)
        self.assertEqual(first, second)
        self.assertTrue(first.startswith(b"\x89PNG\r\n\x1a\n"))
        width, height = struct.unpack(">II", first[16:24])
        self.assertEqual((width, height), (4, 4))
        self.assertEqual(bench.sha256_bytes(first), bench.sha256_bytes(second))

    def test_different_sides_differ(self):
        self.assertNotEqual(bench.synth_png(2), bench.synth_png(3))


class ExpectationTests(unittest.TestCase):
    def test_expected_counts(self):
        self.assertEqual(bench.expected_counts("image", 3), {"picture": 3, "equation": 0, "table": 0})
        self.assertEqual(bench.expected_counts("mix", 4), {"picture": 0, "equation": 2, "table": 2})
        self.assertEqual(bench.expected_counts("mix", 5), {"picture": 0, "equation": 3, "table": 2})

    def test_expected_commands(self):
        with_batch = bench.expected_commands(6)
        without = bench.expected_commands(0)
        self.assertEqual(with_batch.count("command.batch"), 1)
        self.assertEqual(without.count("command.batch"), 0)
        self.assertEqual(len(with_batch), len(without) + 1)

    def test_expected_object_commands(self):
        self.assertEqual(bench.expected_object_commands("image", 2), ["image.insert", "image.insert"])
        self.assertEqual(
            bench.expected_object_commands("mix", 3),
            ["equation.insert", "table.insert", "equation.insert"],
        )


class ParseResponsesTests(unittest.TestCase):
    def test_valid(self):
        value, error = bench.parse_responses(b'[{"command":"x","ok":true}]')
        self.assertIsNone(error)
        self.assertEqual(value[0]["command"], "x")

    def test_empty(self):
        _, error = bench.parse_responses(b"   ")
        self.assertIsNotNone(error)

    def test_not_json(self):
        _, error = bench.parse_responses(b"hae: boom")
        self.assertIsNotNone(error)

    def test_not_a_list(self):
        _, error = bench.parse_responses(b'{"ok":true}')
        self.assertIsNotNone(error)


class ManifestTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.bin_dir = self.root / "install"
        self.bin_dir.mkdir()
        self.binary = self.bin_dir / "bin" / "hae"
        self.binary.parent.mkdir()
        self.binary.write_bytes(b"fake-binary-bytes")
        self.binary_sha = bench.sha256_bytes(b"fake-binary-bytes")

    def _write_manifest(self, *, name="hae", sha=None, profile="release", path=None):
        manifest = {
            "sourceCommit": "0" * 40,
            "buildProfile": profile,
            "files": [{"name": name, "bytes": len(b"fake-binary-bytes"),
                       "sha256": self.binary_sha if sha is None else sha}],
        }
        target = path or (self.bin_dir / "manifest.json")
        target.write_text(json.dumps(manifest), encoding="utf-8")
        return target

    def test_matching_installed_manifest(self):
        self._write_manifest()
        info = bench.binary_provenance(self.binary)
        self.assertIsNone(info["manifest_error"])
        self.assertTrue(info["binary_sha256_matches_manifest"])
        self.assertEqual(info["manifest_expected_binary_sha256"], self.binary_sha)
        self.assertEqual(info["manifest_build_profile"], "release")
        self.assertEqual(info["manifest_origin"], "installed")
        # manifest file hash is distinct from the expected binary hash
        self.assertNotEqual(info["manifest_file_sha256"], info["manifest_expected_binary_sha256"])

    def test_missing_manifest(self):
        info = bench.binary_provenance(self.binary)
        self.assertIsNotNone(info["manifest_error"])
        self.assertIsNone(info["binary_sha256_matches_manifest"])

    def test_mismatched_sha(self):
        self._write_manifest(sha="f" * 64)
        info = bench.binary_provenance(self.binary)
        self.assertIsNotNone(info["manifest_error"])
        self.assertFalse(info["binary_sha256_matches_manifest"])

    def test_wrong_build_profile(self):
        self._write_manifest(profile="debug")
        info = bench.binary_provenance(self.binary)
        self.assertIsNotNone(info["manifest_error"])

    def test_missing_entry(self):
        self._write_manifest(name="hae-jsonl")
        info = bench.binary_provenance(self.binary)
        self.assertIsNotNone(info["manifest_error"])

    def test_supplied_manifest_argument(self):
        receipt = self.root / "receipt.json"
        self._write_manifest(path=receipt)
        info = bench.binary_provenance(self.binary, receipt)
        self.assertIsNone(info["manifest_error"])
        self.assertEqual(info["manifest_origin"], "argument")

    def test_missing_binary(self):
        info = bench.binary_provenance(self.root / "nope" / "hae")
        self.assertIsNotNone(info["manifest_error"])

    def test_cli_executes_resolved_relative_binary(self):
        self.binary.write_text("#!/usr/bin/env python3\nprint('[]')\n", encoding="utf-8")
        self.binary.chmod(0o755)
        self.binary_sha = bench.sha256_file(self.binary)
        self._write_manifest()
        out_dir = self.root / "relative-evidence"
        proc = subprocess.run(
            [sys.executable, str(MODULE_PATH), "--binary", "install/bin/hae",
             "--output-dir", str(out_dir), "--counts", "1", "--no-control"],
            cwd=self.root, capture_output=True, text=True, timeout=10,
        )
        # The fake executable deliberately fails engine assertions, but must run
        # and retain the evidence rather than fail spawn after changing cwd.
        self.assertNotIn("Traceback", proc.stderr)
        self.assertEqual(proc.returncode, 1)
        self.assertTrue((out_dir / "results.json").is_file())
        self.assertEqual((out_dir / "runs/image-count1/r1/stdout.txt").read_bytes(), b"[]\n")

    def test_cli_refuses_unfrozen_before_output_mutation(self):
        # A binary with no manifest must fail before the output directory exists.
        out_dir = self.root / "evidence"
        proc = subprocess.run(
            [sys.executable, str(MODULE_PATH), "--binary", str(self.binary),
             "--output-dir", str(out_dir), "--counts", "1"],
            capture_output=True, text=True, timeout=60,
        )
        self.assertEqual(proc.returncode, 2, proc.stderr)
        self.assertFalse(out_dir.exists(), "output-dir must not be created on manifest failure")


class RunCommandTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.cwd = self.temp.name

    def _run(self, code, **kwargs):
        kwargs.setdefault("timeout", 15.0)
        kwargs.setdefault("output_limit", 4096)
        return bench._run_command([sys.executable, "-c", code], b"", self.cwd, **kwargs)

    def test_small_output_not_truncated(self):
        outcome = self._run("import sys; sys.stdout.write('ok')")
        self.assertEqual(outcome["returncode"], 0)
        self.assertEqual(outcome["stdout"], b"ok")
        self.assertFalse(outcome["output_limit_exceeded"])
        self.assertFalse(outcome["timed_out"])

    def test_stdout_multibyte_byte_bound(self):
        code = "import sys\nwhile True:\n    sys.stdout.write('\uac00'*10000); sys.stdout.flush()"
        outcome = self._run(code)
        self.assertTrue(outcome["stdout_exceeded"])
        self.assertTrue(outcome["output_limit_exceeded"])
        self.assertLessEqual(len(outcome["stdout"]), 4096)
        self.assertGreater(len(outcome["stdout"]), 0)  # bounded evidence retained
        self.assertFalse(outcome["timed_out"])
        outcome["stdout"].decode("utf-8", "replace")  # must never raise

    def test_stderr_multibyte_byte_bound(self):
        code = "import sys\nwhile True:\n    sys.stderr.write('\uac00'*10000); sys.stderr.flush()"
        outcome = self._run(code)
        self.assertTrue(outcome["stderr_exceeded"])
        self.assertLessEqual(len(outcome["stderr"]), 4096)

    @unittest.skipUnless(hasattr(os, "fork"), "POSIX process groups required")
    def test_timeout_covers_descendant_after_leader_exit(self):
        pid_file = Path(self.cwd) / "descendant.pid"
        code = (
            "import os,signal,time\n"
            "pid=os.fork()\n"
            "if pid == 0:\n"
            "    signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            "    time.sleep(30)\n"
            "    os._exit(0)\n"
            f"open({str(pid_file)!r},'w').write(str(pid))\n"
            "print('leader finished', flush=True)\n"
            "os._exit(0)\n"
        )
        start = time.perf_counter()
        try:
            outcome = self._run(code, timeout=0.2)
            self.assertLess(time.perf_counter() - start, 2.0)
            self.assertTrue(outcome["timed_out"])
            self.assertEqual(outcome["stdout"], b"leader finished\n")
            # A killed orphan can briefly remain a zombie until init reaps it.
            stat = Path(f"/proc/{pid_file.read_text()}/stat")
            exit_deadline = time.perf_counter() + 1.0
            while stat.exists():
                try:
                    state = stat.read_text().split()[2]
                except FileNotFoundError:
                    break
                if state == "Z":
                    break
                if time.perf_counter() >= exit_deadline:
                    self.fail(f"descendant still live after cleanup: {state}")
                time.sleep(0.005)  # SIGKILL delivery is asynchronous.
        finally:
            if pid_file.exists():
                try:
                    os.kill(int(pid_file.read_text()), signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def test_timeout_terminates_within_bound(self):
        start = time.perf_counter()
        outcome = self._run("import time; time.sleep(30)", timeout=0.5)
        elapsed = time.perf_counter() - start
        self.assertTrue(outcome["timed_out"])
        self.assertIsNotNone(outcome["returncode"])
        self.assertLess(elapsed, 10.0)


class ParseFailureEvidenceTests(unittest.TestCase):
    def test_disk_evidence_preserved_without_stdout(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            run_dir = root / "r1"
            run_dir.mkdir()
            (run_dir / "script.json").write_text("[]", encoding="utf-8")
            (run_dir / "stdout.txt").write_bytes(b"")
            (run_dir / "stderr.txt").write_bytes(b"hae: boom")
            (run_dir / "created.hwpx").write_bytes(b"created-bytes")
            (run_dir / "exported.hwpx").write_bytes(b"exported-bytes")
            image = root / "i.png"
            image.write_bytes(b"png-bytes")
            image_sha = bench.sha256_bytes(b"png-bytes")
            meta = {
                "created_path": str(run_dir / "created.hwpx"),
                "exported_path": str(run_dir / "exported.hwpx"),
                "kind_queries": list(bench.KIND_QUERIES),
                "batch_step_count": 0,
                "batch_template": None,
            }
            run = {"timed_out": False, "returncode": 2,
                   "stdout_exceeded": False, "stderr_exceeded": False,
                   "stdout": b"", "stderr": b"hae: boom"}
            ok, summary = bench.validate_scenario(
                run, None, "empty stdout", meta, "image", 0, image_sha, image, ["title"]
            )
            self.assertFalse(ok)
            names = {c["name"] for c in summary["checks"]}
            for expected in ("created_package_exists", "image_unchanged",
                             "export_package_exists", "no_unexpected_files", "stdout_parsed"):
                self.assertIn(expected, names)
            # file-level evidence is still recorded even though stdout is unusable
            self.assertEqual(summary["created_disk_sha256"], bench.sha256_bytes(b"created-bytes"))
            self.assertEqual(summary["export_sha256"], bench.sha256_bytes(b"exported-bytes"))
            parsed = next(c for c in summary["checks"] if c["name"] == "stdout_parsed")
            self.assertFalse(parsed["ok"])


class ConsistencyTests(unittest.TestCase):
    def test_single_fixture_sha(self):
        scenarios = [
            {"scenario": "image-count1", "result": {"created_sha256": "a", "export_sha256": "x"}},
            {"scenario": "mix-count1", "result": {"created_sha256": "a", "export_sha256": "y"}},
        ]
        checks = bench.compute_consistency(scenarios)
        single = next(c for c in checks if c["name"] == "single_fixture_sha_across_scenarios")
        self.assertTrue(single["ok"])

    def test_repeat_stability(self):
        scenarios = [
            {"scenario": "image-count1", "result": {"created_sha256": "a", "export_sha256": "x"}},
            {"scenario": "image-count1", "result": {"created_sha256": "a", "export_sha256": "x"}},
            {"scenario": "image-count1", "result": {"created_sha256": "b", "export_sha256": "z"}},
        ]
        checks = bench.compute_consistency(scenarios)
        repeat = next(c for c in checks if c["name"] == "repeats_created_sha_stable::image-count1")
        self.assertFalse(repeat["ok"])


if __name__ == "__main__":
    unittest.main()
