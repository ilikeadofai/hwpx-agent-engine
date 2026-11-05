#!/usr/bin/env python3
"""Bounded, reproducible benchmark of object ``command.batch`` via the real CLI.

This measures the *current* cost of repeated object insertion in one atomic
``command.batch`` on the installed ``hae`` release binary, before any caching or
API change. It is an end-to-end benchmark: every scenario runs the real installed
``hae`` executable, not an in-process mirror of its code.

What a scenario does, all in one ``hae script`` invocation:

1. ``document.create`` a fixed synthetic HWPX (constant moderate paragraph count)
2. ``document.open`` it (source package)
3. ``element.query`` the paragraphs to address constant anchors
4. ``command.batch`` one atomic revision of N object inserts
   - family ``image``: N repeated ``image.insert`` of the *same* PNG path
   - family ``mix``: ceil(N/2) ``equation.insert`` + floor(N/2) ``table.insert``
5. ``element.query`` the inserted object kinds
6. ``document.export`` to a new package
7. ``document.open`` the exported package and re-query (export/reopen validation)

Only ``command.batch`` step count varies; the input fixture is constant. A
``control-no-batch`` scenario runs the same flow without the batch in its own
process invocation, so the difference between a count row and its control is the
whole-invocation overhead of the batch, run on the same host. That difference
also includes exporting, reopening and querying a larger package, so it is not
isolated batch-insertion time.

Recorded per scenario: whole-invocation wall/user/sys time, binary SHA-256,
installed-manifest expected SHA-256 and source commit, the exact script, input
and output package bytes, per-step outcomes, object counts, export/reopen
metadata and unique node ids. No timing threshold is asserted and no speedup is
claimed; failures are recorded and never masked.

Frozen binary by default
------------------------
By default the harness discovers the installed ``manifest.json`` beside the
resolved binary (``<install-dir>/bin/hae`` -> ``<install-dir>/manifest.json``),
requires a ``files[]`` entry named after the binary whose ``sha256`` equals the
binary's own hash, and requires ``buildProfile == "release"``. A run against a
binary with no matching manifest is refused *before* any output is written.
The receipt records a declared release profile, not independent build attestation.
``--binary-manifest`` points
at a supplied build receipt with the same schema for a build that is not laid out
as an installed prefix; the receipt's entry must still match the binary hash.

Bounds
------
Child stdout/stderr are drained by nonblocking pipe I/O against a hard **byte** budget
while the process runs. If the child overproduces, it is terminated (process
group) and the bounded bytes already collected are kept. A subprocess wall-clock
timeout is also enforced. Neither path loses the evidence already written.

stdlib-only. Output directories are preserved (never deleted) and a non-empty
``--output-dir`` is always refused, so prior evidence is never overwritten.
Results are re-written after every scenario so a later failure cannot erase
earlier results.

Usage:
    python3 scripts/benchmark_object_batch.py \
        --binary /home/mattc/.local/bin/hae \
        --output-dir spikes/work/perfection-20261019/batch-benchmark/run-1
"""
from __future__ import annotations

import argparse
import binascii
import hashlib
import json
import math
import os
import platform
import resource
import signal
import selectors
import struct
import subprocess
import sys
import time
import zlib
from pathlib import Path

DEFAULT_BINARY = "/home/mattc/.local/bin/hae"
DEFAULT_OUTPUT_DIR = "spikes/work/perfection-20261019/batch-benchmark/run"
DEFAULT_COUNTS = (1, 6, 24)
DEFAULT_PARAGRAPH_COUNT = 60
DEFAULT_PNG_SIDE = 32
DEFAULT_TIMEOUT = 120.0
DEFAULT_OUTPUT_LIMIT_BYTES = 4 * 1024 * 1024
OUTPUT_CHUNK_BYTES = 64 * 1024
REQUIRED_BUILD_PROFILE = "release"
FAMILIES = ("image", "mix")
KIND_QUERIES = ("picture", "equation", "table")
BODY_SENTENCE = "실험 기록과 관찰 내용을 담은 문장으로, 탐구 보고서 본문을 대표합니다."
RUN_EVIDENCE_FILES = {"script.json", "stdout.txt", "stderr.txt", "created.hwpx", "exported.hwpx"}


# --------------------------------------------------------------------------- #
# Synthetic fixtures (stdlib only)
# --------------------------------------------------------------------------- #
def synth_png(side: int) -> bytes:
    """A deterministic, valid, non-interlaced 8-bit RGB PNG of side x side."""

    def chunk(tag: bytes, data: bytes) -> bytes:
        body = tag + data
        return (
            struct.pack(">I", len(data))
            + body
            + struct.pack(">I", binascii.crc32(body) & 0xFFFFFFFF)
        )

    raw = bytearray()
    for y in range(side):
        raw.append(0)  # filter type 0 per scanline
        for x in range(side):
            raw += bytes(((x * 7) % 256, (y * 11) % 256, (x + y) % 256))
    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(raw), 9))
    png += chunk(b"IEND", b"")
    return png


# --------------------------------------------------------------------------- #
# Hashing / provenance
# --------------------------------------------------------------------------- #
def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def git_output(repo: Path, *args: str) -> str | None:
    try:
        proc = subprocess.run(
            ["git", "-C", str(repo), *args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=30,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if proc.returncode != 0:
        return None
    return proc.stdout.strip()


def cpu_model() -> str | None:
    try:
        with open("/proc/cpuinfo", "r", encoding="utf-8", errors="replace") as handle:
            for line in handle:
                if line.lower().startswith("model name"):
                    return line.split(":", 1)[1].strip()
    except OSError:
        return None
    return None


def load_context() -> dict:
    context: dict = {
        "os_cpu_count": os.cpu_count(),
        "cpu_model": cpu_model(),
        "loadavg": None,
        "proc_loadavg": None,
    }
    try:
        context["loadavg"] = list(os.getloadavg())
    except (OSError, AttributeError):
        pass
    try:
        context["proc_loadavg"] = Path("/proc/loadavg").read_text(encoding="utf-8").strip()
    except OSError:
        pass
    return context


def environment_metadata() -> dict:
    return {
        "python_version": sys.version.split()[0],
        "python_executable": sys.executable,
        "zlib_compile_version": zlib.ZLIB_VERSION,
        "zlib_runtime_version": getattr(zlib, "ZLIB_RUNTIME_VERSION", None),
        "platform": platform.platform(),
        "system": platform.system(),
        "release": platform.release(),
        "machine": platform.machine(),
        **load_context(),
    }


def read_manifest(manifest_path: Path) -> tuple[dict | None, bytes | None, str | None]:
    """Return (parsed manifest, raw bytes, error)."""
    try:
        raw = manifest_path.read_bytes()
    except OSError as exc:
        return None, None, f"manifest unreadable: {exc}"
    try:
        parsed = json.loads(raw.decode("utf-8"))
    except (ValueError, UnicodeDecodeError) as exc:
        return None, raw, f"manifest is not valid JSON: {exc}"
    if not isinstance(parsed, dict):
        return None, raw, "manifest JSON is not an object"
    return parsed, raw, None


def binary_provenance(binary: Path, manifest_arg: Path | None = None) -> dict:
    """Resolve the binary and load the matching install manifest / receipt.

    The returned dict records the actual binary hash, the manifest file hash and
    the manifest's *expected* hash for this binary as three distinct fields. No
    claim is made that the manifest proves the source tree matches the binary;
    ``sourceCommit`` and the repo HEAD are recorded separately as facts.
    """
    resolved = Path(os.path.realpath(binary))
    info: dict = {
        "binary_arg": str(binary),
        "resolved": str(resolved),
        "binary_sha256": None,
        "binary_bytes": None,
        "manifest_origin": "argument" if manifest_arg is not None else "installed",
        "manifest_path": None,
        "manifest_file_sha256": None,
        "manifest_source_commit": None,
        "manifest_build_profile": None,
        "manifest_expected_binary_sha256": None,
        "manifest_expected_binary_bytes": None,
        "binary_sha256_matches_manifest": None,
        "manifest_error": None,
    }
    if not resolved.is_file():
        info["manifest_error"] = f"binary not found: {binary}"
        return info
    info["binary_sha256"] = sha256_file(resolved)
    info["binary_bytes"] = resolved.stat().st_size

    if manifest_arg is not None:
        manifest_path = Path(manifest_arg)
    else:
        # Layout: <prefix>/<install-dir>/bin/hae -> <prefix>/<install-dir>/manifest.json
        manifest_path = resolved.parent.parent / "manifest.json"
    info["manifest_path"] = str(manifest_path)

    if not manifest_path.is_file():
        info["manifest_error"] = f"manifest not found ({info['manifest_origin']}): {manifest_path}"
        return info
    parsed, raw, error = read_manifest(manifest_path)
    if raw is not None:
        info["manifest_file_sha256"] = sha256_bytes(raw)
    if error is not None or parsed is None:
        info["manifest_error"] = error or "manifest could not be read"
        return info

    info["manifest_source_commit"] = parsed.get("sourceCommit")
    info["manifest_build_profile"] = parsed.get("buildProfile")
    entries = parsed.get("files")
    if not isinstance(entries, list):
        info["manifest_error"] = "manifest has no 'files' array"
        return info
    entry = None
    for candidate in entries:
        if isinstance(candidate, dict) and candidate.get("name") == resolved.name:
            entry = candidate
            break
    if entry is None:
        info["manifest_error"] = f"manifest has no 'files' entry named {resolved.name!r}"
        return info
    info["manifest_expected_binary_sha256"] = entry.get("sha256")
    info["manifest_expected_binary_bytes"] = entry.get("bytes")
    info["binary_sha256_matches_manifest"] = (
        entry.get("sha256") is not None and entry.get("sha256") == info["binary_sha256"]
    )
    if not info["binary_sha256_matches_manifest"]:
        info["manifest_error"] = (
            "binary sha256 does not match the manifest entry for "
            f"{resolved.name!r}: binary={info['binary_sha256']} "
            f"manifest={info['manifest_expected_binary_sha256']}"
        )
        return info
    if info["manifest_build_profile"] != REQUIRED_BUILD_PROFILE:
        info["manifest_error"] = (
            f"manifest buildProfile is {info['manifest_build_profile']!r}, "
            f"expected {REQUIRED_BUILD_PROFILE!r}"
        )
        return info
    return info


def source_provenance() -> dict:
    repo = repo_root()
    return {
        "repo": str(repo),
        "head_commit": git_output(repo, "rev-parse", "HEAD"),
        "head_subject": git_output(repo, "log", "-1", "--pretty=%s"),
        "worktree_status": git_output(repo, "status", "--porcelain") or "",
    }


# --------------------------------------------------------------------------- #
# Scenario construction
# --------------------------------------------------------------------------- #
def anchor_ref(index: int) -> str:
    return f"$paras.matches.{index}.nodeId"


def batch_steps(family: str, count: int, image_path: str) -> list[dict]:
    steps: list[dict] = []
    for k in range(count):
        target = anchor_ref(k + 1)  # index 0 owns section properties; skip it
        if family == "image":
            steps.append(
                {
                    "command": "image.insert",
                    "params": {
                        "target": target,
                        "position": "after",
                        "path": image_path,
                        "width": 8000,
                        "height": 8000,
                    },
                }
            )
        elif family == "mix":
            if k % 2 == 0:
                steps.append(
                    {
                        "command": "equation.insert",
                        "params": {
                            "target": target,
                            "position": "after",
                            "script": "x ^ 2 + 1",
                            "width": 12000,
                            "height": 3000,
                        },
                    }
                )
            else:
                steps.append(
                    {
                        "command": "table.insert",
                        "params": {
                            "target": target,
                            "position": "after",
                            "rows": 2,
                            "columns": 2,
                            "width": 24000,
                            "rowHeight": 2000,
                            "cells": [["방법", "결과"], ["정확값", "1/3"]],
                        },
                    }
                )
        else:
            raise ValueError(f"unknown family {family!r}")
    return steps


def expected_counts(family: str, count: int) -> dict:
    if family == "image":
        return {"picture": count, "equation": 0, "table": 0}
    if family == "mix":
        equations = (count + 1) // 2
        tables = count // 2
        return {"picture": 0, "equation": equations, "table": tables}
    raise ValueError(family)


def expected_object_commands(family: str, count: int) -> list[str]:
    if family == "image":
        return ["image.insert"] * count
    if family == "mix":
        return ["equation.insert" if k % 2 == 0 else "table.insert" for k in range(count)]
    raise ValueError(family)


def expected_object_kind(family: str, k: int) -> str:
    if family == "image":
        return "picture"
    if family == "mix":
        return "equation" if k % 2 == 0 else "table"
    raise ValueError(family)


def expected_commands(count: int) -> list[str]:
    commands = ["document.create", "document.open", "element.query"]
    if count > 0:
        commands.append("command.batch")
    commands += ["element.query"] * len(KIND_QUERIES)
    commands += ["document.export", "document.open"]
    commands += ["element.query"] * len(KIND_QUERIES)
    return commands


def paragraphs(count: int) -> list[str]:
    body = [f"본문 {i}. {BODY_SENTENCE}" for i in range(1, count + 1)]
    return ["객체 배치 벤치마크 기준 문서"] + body


def build_scenario(
    family: str,
    count: int,
    run_dir: Path,
    image_path: str,
    paragraph_list: list[str],
) -> tuple[list[dict], dict]:
    """Return (script_steps, meta). Paths are absolute inside the roots."""
    created = run_dir / "created.hwpx"
    exported = run_dir / "exported.hwpx"

    steps: list[dict] = [
        {
            "command": "document.create",
            "params": {
                "path": str(created),
                "title": "객체 배치 벤치마크 기준 문서",
                "paragraphs": paragraph_list,
            },
            "saveAs": "created",
        },
        {"command": "document.open", "params": {"path": str(created)}, "saveAs": "open"},
        {"command": "element.query", "params": {"kind": "paragraph"}, "saveAs": "paras"},
    ]
    batch_template = None
    if count > 0:
        batch_template = {
            "command": "command.batch",
            "expectedVersion": "$revision",
            "params": {"steps": batch_steps(family, count, image_path)},
            "saveAs": "batch",
        }
        steps.append(batch_template)
    for kind in KIND_QUERIES:
        steps.append({"command": "element.query", "params": {"kind": kind}, "saveAs": f"q_{kind}"})
    steps.append({"command": "document.export", "params": {"path": str(exported)}, "saveAs": "export"})
    steps.append({"command": "document.open", "params": {"path": str(exported)}, "saveAs": "reopen"})
    for kind in KIND_QUERIES:
        steps.append(
            {"command": "element.query", "params": {"kind": kind}, "saveAs": f"rq_{kind}"}
        )
    meta = {
        "created_path": str(created),
        "exported_path": str(exported),
        "kind_queries": list(KIND_QUERIES),
        "batch_step_count": count,
        "batch_template": batch_template,
    }
    return steps, meta


# --------------------------------------------------------------------------- #
# Execution (live byte-bounded capture)
# --------------------------------------------------------------------------- #
def _terminate(proc: subprocess.Popen) -> None:
    """Reap the leader and kill its group even if the leader already exited."""
    try:
        # start_new_session makes the initial child PID the process group ID.
        # getpgid(pid) fails after the leader is reaped, while its children can
        # still retain the pipes and continue executing in that group.
        os.killpg(proc.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        proc.wait(timeout=0.25)
    except subprocess.TimeoutExpired:
        pass
    finally:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    proc.wait()


def _run_command(
    command: list[str],
    stdin_bytes: bytes,
    cwd: str,
    timeout: float,
    output_limit: int,
) -> dict:
    """Bound input/output and the full pipe lifetime, including descendants.

    Nonblocking pipe I/O avoids reader/feed threads that could outlive a child
    after a descendant inherits its pipes. The deadline remains active until the
    leader exits AND all pipes finish. Evidence is retained in bytes per stream.
    """
    buffers = {"stdout": bytearray(), "stderr": bytearray()}
    exceeded = {"stdout": False, "stderr": False}
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.perf_counter()
    proc = subprocess.Popen(
        command,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        cwd=cwd,
        start_new_session=True,
    )
    timed_out = False
    offset = 0
    try:
        with selectors.DefaultSelector() as ready:
            for name, stream in (("stdout", proc.stdout), ("stderr", proc.stderr)):
                os.set_blocking(stream.fileno(), False)
                ready.register(stream, selectors.EVENT_READ, name)
            if stdin_bytes:
                os.set_blocking(proc.stdin.fileno(), False)
                ready.register(proc.stdin, selectors.EVENT_WRITE, "stdin")
            else:
                proc.stdin.close()
            deadline = start + timeout
            while ready.get_map() or proc.poll() is None:
                remaining = deadline - time.perf_counter()
                if remaining <= 0:
                    timed_out = True
                    break
                for key, _ in ready.select(timeout=min(0.05, remaining)):
                    stream = key.fileobj
                    if key.data == "stdin":
                        try:
                            offset += os.write(stream.fileno(), stdin_bytes[offset:offset + OUTPUT_CHUNK_BYTES])
                        except BlockingIOError:
                            continue
                        except BrokenPipeError:
                            offset = len(stdin_bytes)
                        if offset == len(stdin_bytes):
                            ready.unregister(stream)
                            stream.close()
                    else:
                        try:
                            chunk = os.read(stream.fileno(), OUTPUT_CHUNK_BYTES)
                        except BlockingIOError:
                            continue
                        if not chunk:
                            ready.unregister(stream)
                            stream.close()
                            continue
                        buf = buffers[key.data]
                        room = output_limit - len(buf)
                        buf.extend(chunk[:room])
                        if len(chunk) > room:
                            exceeded[key.data] = True
                if any(exceeded.values()):
                    break
    finally:
        # Also remove descendants whose pipes are closed but who still run.
        _terminate(proc)
        for stream in (proc.stdin, proc.stdout, proc.stderr):
            stream.close()
    wall = time.perf_counter() - start
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    return {
        "returncode": proc.returncode,
        "timed_out": timed_out,
        "stdout_exceeded": exceeded["stdout"],
        "stderr_exceeded": exceeded["stderr"],
        "output_limit_exceeded": any(exceeded.values()),
        "wall_seconds": wall,
        "child_cpu_user_seconds": after.ru_utime - before.ru_utime,
        "child_cpu_sys_seconds": after.ru_stime - before.ru_stime,
        "stdout": bytes(buffers["stdout"]),
        "stderr": bytes(buffers["stderr"]),
    }


def run_once(
    binary: Path,
    out_root: Path,
    run_dir: Path,
    steps: list[dict],
    timeout: float,
    output_limit: int,
) -> dict:
    run_dir.mkdir(parents=True, exist_ok=True)
    script_text = json.dumps(steps, ensure_ascii=False, indent=1)
    script_bytes = script_text.encode("utf-8")
    (run_dir / "script.json").write_bytes(script_bytes)

    outcome = _run_command(
        [str(binary), "script", "--input-root", str(out_root), "--output-root", str(out_root), "-"],
        script_bytes,
        str(out_root),
        timeout,
        output_limit,
    )
    (run_dir / "stdout.txt").write_bytes(outcome["stdout"])
    (run_dir / "stderr.txt").write_bytes(outcome["stderr"])
    return outcome


def parse_responses(raw: bytes) -> tuple[list | None, str | None]:
    stripped = raw.strip()
    if not stripped:
        return None, "empty stdout"
    try:
        value = json.loads(stripped.decode("utf-8"))
    except (ValueError, UnicodeDecodeError) as exc:
        return None, f"stdout is not JSON: {exc}"
    if not isinstance(value, list):
        return None, f"stdout JSON is {type(value).__name__}, expected list"
    return value, None


def find_step(responses: list, command: str, occurrence: int = 0) -> dict | None:
    seen = 0
    for item in responses:
        if isinstance(item, dict) and item.get("command") == command:
            if seen == occurrence:
                return item
            seen += 1
    return None


def _kind_index(meta: dict, kind: str, after_reopen: bool) -> int:
    """Occurrence index of an ``element.query`` for ``kind`` among query steps.

    Occurrence 0 is the initial ``kind=paragraph`` anchor query, so the object
    queries start at 1 and the post-reopen repeats follow them.
    """
    kinds = meta["kind_queries"]
    pos = kinds.index(kind)
    total = len(kinds)
    return 1 + total + pos if after_reopen else 1 + pos


# --------------------------------------------------------------------------- #
# Validation
# --------------------------------------------------------------------------- #
def validate_scenario(
    run: dict,
    responses: list | None,
    parse_error: str | None,
    meta: dict,
    family: str,
    count: int,
    image_sha_before: str,
    image_path: Path,
    paragraph_list: list[str],
) -> tuple[bool, dict]:
    checks: list[dict] = []

    def check(name: str, ok, detail=None, skipped: bool = False) -> None:
        checks.append({"name": name, "ok": None if skipped else bool(ok),
                       "skipped": bool(skipped), "detail": detail})

    # ---- resource preflight (always recorded) ----
    check("subprocess_not_timed_out", not run["timed_out"],
          run.get("timeout_seconds") if run["timed_out"] else None)
    check("returncode_zero", run["returncode"] == 0, run["returncode"])
    check("stdout_not_truncated", not run["stdout_exceeded"],
          None if not run["stdout_exceeded"] else len(run["stdout"]))
    check("stderr_not_truncated", not run["stderr_exceeded"],
          None if not run["stderr_exceeded"] else len(run["stderr"]))

    expected_counts_map = expected_counts(family, count)
    created_path = Path(meta["created_path"])
    exported_path = Path(meta["exported_path"])

    # ---- file-level evidence (always, even when stdout is unparseable) ----
    created_disk_bytes = created_disk_sha = None
    if created_path.is_file():
        created_disk_bytes = created_path.stat().st_size
        created_disk_sha = sha256_file(created_path)
    check("created_package_exists", created_path.is_file(), str(created_path))

    image_unchanged = image_path.is_file() and sha256_file(image_path) == image_sha_before
    check("image_unchanged", image_unchanged)

    export_disk_bytes = export_disk_sha = None
    if exported_path.is_file():
        export_disk_bytes = exported_path.stat().st_size
        export_disk_sha = sha256_file(exported_path)
    check("export_package_exists", exported_path.is_file(), str(exported_path))

    run_dir = created_path.parent
    if run_dir.is_dir():
        unexpected = sorted(p.name for p in run_dir.iterdir() if p.name not in RUN_EVIDENCE_FILES)
        check("no_unexpected_files", not unexpected, unexpected)

    summary: dict = {
        "checks": checks,
        "created_disk_bytes": created_disk_bytes,
        "created_disk_sha256": created_disk_sha,
        "created_response_bytes": None,
        "created_sha256": created_disk_sha,
        "export_bytes": export_disk_bytes,
        "export_sha256": export_disk_sha,
        "observed_query_counts": {},
        "reopened_query_counts": {},
        "expected_counts": expected_counts_map,
        "open_document_id": None,
        "reopen_document_id": None,
        "open_node_count": None,
        "reopen_node_count": None,
        "batch_created_node_count": 0,
        "session_id": None,
        "parse_error": parse_error,
    }

    if parse_error is not None:
        # stdout could not be parsed; response-bound checks cannot run, but the
        # file-level evidence above is preserved and the scenario still fails.
        check("stdout_parsed", False, parse_error)
        ok = all(c["ok"] for c in checks if not c["skipped"])
        return ok, summary
    check("stdout_parsed", True)
    summary["parse_error"] = None

    # ---- response envelope integrity ----
    session_ids = sorted({r.get("sessionId") for r in responses if isinstance(r, dict)})
    if len(session_ids) == 1:
        summary["session_id"] = session_ids[0]
    check("single_session", len(session_ids) == 1 and session_ids[0] is not None, session_ids)
    check("schema_version_1",
          all(isinstance(r, dict) and r.get("schemaVersion") == 1 for r in responses),
          sorted({r.get("schemaVersion") for r in responses if isinstance(r, dict)}))
    observed_commands = [r.get("command") if isinstance(r, dict) else None for r in responses]
    check("expected_step_commands", observed_commands == expected_commands(count),
          {"observed": observed_commands})
    not_ok = [f"{i}:{r.get('command')}" for i, r in enumerate(responses)
              if not (isinstance(r, dict) and r.get("ok"))]
    check("all_responses_ok", not not_ok, not_ok)
    error_diagnostics = [
        d for r in responses if isinstance(r, dict)
        for d in (r.get("diagnostics") or [])
        if isinstance(d, dict) and d.get("severity") == "error"
    ]
    check("no_error_diagnostics", not error_diagnostics, error_diagnostics)

    # ---- document.create ----
    create = find_step(responses, "document.create")
    create_ok = bool(create and create.get("ok"))
    check("document_create_ok", create_ok, None if create_ok else (create or {}).get("diagnostics"))
    if create_ok:
        cres = create["result"]
        summary["created_response_bytes"] = cres.get("bytes")
        summary["created_sha256"] = cres.get("sha256") or created_disk_sha
        check("create_paragraph_count", cres.get("paragraphCount") == len(paragraph_list),
              {"observed": cres.get("paragraphCount"), "expected": len(paragraph_list)})
        check("create_bytes_match_disk", cres.get("bytes") == created_disk_bytes,
              {"response": cres.get("bytes"), "disk": created_disk_bytes})
        check("source_package_unmodified", created_disk_sha is not None and created_disk_sha == cres.get("sha256"),
              {"disk": created_disk_sha, "create": cres.get("sha256")})
        check("created_sha256_present", bool(cres.get("sha256")))
    else:
        check("source_package_unmodified", None, "document.create failed", skipped=True)
        check("created_sha256_present", None, "document.create failed", skipped=True)

    # ---- document.open (source) ----
    open_step = find_step(responses, "document.open", 0)
    open_ok = bool(open_step and open_step.get("ok"))
    check("document_open_ok", open_ok, None if open_ok else (open_step or {}).get("diagnostics"))
    if open_ok:
        ores = open_step["result"]
        summary["open_document_id"] = ores.get("documentId")
        summary["open_node_count"] = ores.get("nodeCount")
        check("open_revision_zero", ores.get("revision") == 0, ores.get("revision"))
        check("open_node_count_matches_fixture", ores.get("nodeCount") == len(paragraph_list) + 1,
              {"observed": ores.get("nodeCount"), "expected": len(paragraph_list) + 1})
        check("open_document_id_present", bool(ores.get("documentId")))

    # ---- paragraph anchor query ----
    para_query = find_step(responses, "element.query", 0)
    para_ok = bool(para_query and para_query.get("ok"))
    check("paragraph_query_ok", para_ok, None if para_ok else (para_query or {}).get("diagnostics"))
    if para_ok:
        pres = para_query["result"]
        matches = pres.get("matches")
        matches = matches if isinstance(matches, list) else []
        ids = [m.get("nodeId") for m in matches if isinstance(m, dict)]
        check("paragraph_query_document", pres.get("documentId") == summary["open_document_id"])
        check("paragraph_query_revision_zero", pres.get("revision") == 0, pres.get("revision"))
        check("paragraph_match_count", len(matches) == len(paragraph_list),
              {"observed": len(matches), "expected": len(paragraph_list)})
        check("paragraph_node_ids_unique", len(set(ids)) == len(ids) and None not in ids)
        summary["paragraph_node_ids"] = ids

    # ---- command.batch (atomic revision) ----
    batch_created_ids: list[str] = []
    if count > 0:
        batch = find_step(responses, "command.batch")
        batch_ok = bool(batch and batch.get("ok"))
        check("command_batch_ok", batch_ok, None if batch_ok else (batch or {}).get("diagnostics"))
        if batch_ok:
            bres = batch["result"]
            check("batch_outcome_applied", bres.get("outcome") == "applied", bres.get("outcome"))
            before_version = bres.get("beforeVersion")
            after_version = bres.get("afterVersion")
            check("batch_before_version_zero", before_version == 0, before_version)
            check("batch_atomic_revision",
                  isinstance(before_version, int) and after_version == before_version + 1,
                  {"before": before_version, "after": after_version})
            check("batch_history_not_evicted", bres.get("historyEvicted") is False,
                  bres.get("historyEvicted"))
            objects = bres.get("objects")
            if isinstance(objects, list):
                check("batch_object_count", len(objects) == count,
                      {"observed": len(objects), "expected": count})
                check("batch_object_commands",
                      [o.get("command") for o in objects if isinstance(o, dict)]
                      == expected_object_commands(family, count),
                      [o.get("command") for o in objects if isinstance(o, dict)])
                bad_kinds = []
                for k, obj in enumerate(objects):
                    if not isinstance(obj, dict):
                        continue
                    created_nodes = [n for n in (obj.get("created") or []) if isinstance(n, dict)]
                    kinds = [n.get("kind") for n in created_nodes]
                    want = expected_object_kind(family, k)
                    if want not in kinds:
                        bad_kinds.append({"step": k, "want": want, "kinds": kinds})
                    batch_created_ids += [n.get("nodeId") for n in created_nodes]
                check("batch_created_object_kinds", not bad_kinds, bad_kinds)
                check("batch_created_node_ids_unique",
                      bool(batch_created_ids) and len(set(batch_created_ids)) == len(batch_created_ids)
                      and None not in batch_created_ids,
                      {"count": len(batch_created_ids)})
                check("batch_created_nodes_new",
                      set(batch_created_ids).isdisjoint(set(summary.get("paragraph_node_ids") or [])),
                      None)
            else:
                check("batch_objects_present", False, "missing objects report")
    summary["batch_created_node_count"] = len(batch_created_ids)

    # ---- export ----
    export = find_step(responses, "document.export")
    export_ok = bool(export and export.get("ok"))
    check("document_export_ok", export_ok, None if export_ok else (export or {}).get("diagnostics"))
    if export_ok:
        xres = export["result"]
        check("export_exported_version", xres.get("exportedVersion") == (1 if count > 0 else 0),
              xres.get("exportedVersion"))
        check("export_unmodified_passthrough", xres.get("unmodifiedPassthrough") == (count == 0),
              xres.get("unmodifiedPassthrough"))
        check("export_sha_matches_response",
              export_disk_sha is not None and export_disk_sha == xres.get("sha256"),
              {"disk": export_disk_sha, "response": xres.get("sha256")})

    # ---- reopen exported package ----
    reopen = find_step(responses, "document.open", 1)
    reopen_ok = bool(reopen and reopen.get("ok"))
    check("export_reopen_ok", reopen_ok, None if reopen_ok else (reopen or {}).get("diagnostics"))
    if reopen_ok:
        rres = reopen["result"]
        summary["reopen_document_id"] = rres.get("documentId")
        summary["reopen_node_count"] = rres.get("nodeCount")
        check("reopen_new_document_id",
              bool(rres.get("documentId")) and rres.get("documentId") != summary["open_document_id"],
              {"open": summary["open_document_id"], "reopen": rres.get("documentId")})
        check("reopen_revision_zero", rres.get("revision") == 0, rres.get("revision"))
        if summary["open_node_count"] is not None:
            expected_after = summary["open_node_count"] + summary["batch_created_node_count"]
            check("reopen_node_count_transition", rres.get("nodeCount") == expected_after,
                  {"observed": rres.get("nodeCount"), "expected": expected_after,
                   "open": summary["open_node_count"],
                   "batch_created": summary["batch_created_node_count"]})

    # ---- object query counts (pre-export and post-reopen) ----
    observed: dict = {}
    reopened: dict = {}
    for kind in meta["kind_queries"]:
        q = find_step(responses, "element.query", _kind_index(meta, kind, after_reopen=False))
        rq = find_step(responses, "element.query", _kind_index(meta, kind, after_reopen=True))
        q_ok = bool(q and q.get("ok"))
        rq_ok = bool(rq and rq.get("ok"))
        check(f"query_{kind}_ok", q_ok, None if q_ok else (q or {}).get("diagnostics"))
        check(f"reopen_{kind}_ok", rq_ok, None if rq_ok else (rq or {}).get("diagnostics"))
        obs = rob = None
        if q_ok:
            qres = q["result"]
            matches = qres.get("matches") if isinstance(qres.get("matches"), list) else []
            ids = [m.get("nodeId") for m in matches if isinstance(m, dict)]
            obs = len(matches)
            check(f"query_{kind}_document", qres.get("documentId") == summary["open_document_id"])
            check(f"query_{kind}_revision", qres.get("revision") == (1 if count > 0 else 0),
                  qres.get("revision"))
            check(f"query_{kind}_node_ids_unique", len(set(ids)) == len(ids) and None not in ids)
        if rq_ok:
            rres = rq["result"]
            matches = rres.get("matches") if isinstance(rres.get("matches"), list) else []
            ids = [m.get("nodeId") for m in matches if isinstance(m, dict)]
            rob = len(matches)
            check(f"reopen_{kind}_document",
                  bool(rres.get("documentId")) and rres.get("documentId") == summary["reopen_document_id"])
            check(f"reopen_{kind}_revision_zero", rres.get("revision") == 0, rres.get("revision"))
            check(f"reopen_{kind}_node_ids_unique", len(set(ids)) == len(ids) and None not in ids)
        observed[kind] = obs
        reopened[kind] = rob
        check(f"query_{kind}_count", obs == expected_counts_map[kind],
              {"observed": obs, "expected": expected_counts_map[kind]})
        check(f"reopen_{kind}_count", rob == expected_counts_map[kind],
              {"observed": rob, "expected": expected_counts_map[kind]})
    summary["observed_query_counts"] = observed
    summary["reopened_query_counts"] = reopened

    ok = all(c["ok"] for c in checks if not c["skipped"])
    return ok, summary


# --------------------------------------------------------------------------- #
# Argument / parameter validation (pure, runs before any output mutation)
# --------------------------------------------------------------------------- #
def parse_counts(text: str) -> list[int]:
    tokens = [token.strip() for token in text.split(",")]
    if not tokens or all(token == "" for token in tokens):
        raise ValueError("--counts must contain at least one count")
    if any(token == "" for token in tokens):
        raise ValueError(f"--counts contains an empty entry: {text!r}")
    values: list[int] = []
    for token in tokens:
        try:
            values.append(int(token))
        except ValueError:
            raise ValueError(f"--counts entry is not an integer: {token!r}") from None
    if any(value <= 0 for value in values):
        raise ValueError(f"--counts must all be positive: {values}")
    if len(set(values)) != len(values):
        raise ValueError(f"--counts contains duplicates: {values}")
    return values


def validate_parameters(
    *,
    counts: list[int],
    paragraph_count: int,
    png_side: int,
    timeout: float,
    repeats: int,
    output_limit: int,
) -> None:
    if repeats < 1:
        raise ValueError("--repeats must be >= 1")
    if paragraph_count < 1:
        raise ValueError("--paragraph-count must be >= 1")
    if png_side < 1:
        raise ValueError("--png-side must be >= 1")
    if not math.isfinite(timeout) or timeout <= 0:
        raise ValueError("--timeout must be finite and > 0")
    if output_limit < 1:
        raise ValueError("--max-output-bytes must be >= 1")
    if not counts:
        raise ValueError("--counts must contain at least one count")
    if max(counts) > paragraph_count:
        raise ValueError(
            f"largest count {max(counts)} exceeds the {paragraph_count} available paragraph anchors"
        )


# --------------------------------------------------------------------------- #
# Consistency across scenarios / repeats
# --------------------------------------------------------------------------- #
def compute_consistency(scenarios: list[dict]) -> list[dict]:
    checks: list[dict] = []
    created = {s["result"].get("created_sha256") for s in scenarios}
    checks.append({
        "name": "single_fixture_sha_across_scenarios",
        "ok": len(created) == 1 and None not in created,
        "detail": sorted(str(x) for x in created),
    })
    order: list[str] = []
    groups: dict[str, list[dict]] = {}
    for scenario in scenarios:
        name = scenario["scenario"]
        groups.setdefault(name, []).append(scenario)
        if name not in order:
            order.append(name)
    for name in order:
        rows = groups[name]
        if len(rows) < 2:
            continue
        created_shas = {r["result"].get("created_sha256") for r in rows}
        export_shas = {r["result"].get("export_sha256") for r in rows}
        checks.append({
            "name": f"repeats_created_sha_stable::{name}",
            "ok": len(created_shas) == 1 and None not in created_shas,
            "detail": sorted(str(x) for x in created_shas),
        })
        checks.append({
            "name": f"repeats_export_sha_stable::{name}",
            "ok": len(export_shas) == 1 and None not in export_shas,
            "detail": sorted(str(x) for x in export_shas),
        })
    return checks


# --------------------------------------------------------------------------- #
# Output
# --------------------------------------------------------------------------- #
def scenario_name(family: str, count: int) -> str:
    if count == 0:
        return f"control-no-batch-{family}"
    return f"{family}-count{count}"


def _atomic_write(path: Path, text: str) -> None:
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(text, encoding="utf-8")
    os.replace(tmp, path)


def write_outputs(
    out_root: Path,
    provenance: dict,
    scenarios: list[dict],
    consistency: list[dict],
    complete: bool,
) -> None:
    results = {
        "schemaVersion": 2,
        "generatedBy": "scripts/benchmark_object_batch.py",
        "complete": complete,
        "timing_note": (
            "wall_seconds is the whole one-invocation wall time (create -> batch -> "
            "queries -> export -> reopen -> queries); child_cpu_* is that child's CPU. "
            "A control row is a separate invocation on the same host. The count-minus-control "
            "difference is whole-invocation overhead and includes export/reopen/query of a "
            "larger package, not isolated batch-insertion time. No speedup is claimed."
        ),
        "provenance": provenance,
        "scenarios": scenarios,
        "consistency": consistency,
    }
    _atomic_write(out_root / "results.json", json.dumps(results, ensure_ascii=False, indent=2))

    binary = provenance["binary"]
    fixture = provenance["fixture"]
    env = provenance["environment"]
    lines = [
        "# Object `command.batch` benchmark (real installed CLI)",
        "",
        f"- binary: `{binary['binary_arg']}` -> `{binary['resolved']}`",
        f"- binary sha256: `{binary['binary_sha256']}`",
        f"- manifest ({binary['manifest_origin']}): `{binary['manifest_path']}`",
        f"- manifest file sha256: `{binary['manifest_file_sha256']}`",
        f"- manifest expected sha256 for `{Path(binary['resolved']).name}`: "
        f"`{binary['manifest_expected_binary_sha256']}`",
        f"- binary sha256 matches manifest: `{binary['binary_sha256_matches_manifest']}`",
        f"- installed manifest source commit (recorded, not a source-vs-binary proof): "
        f"`{binary['manifest_source_commit']}`",
        f"- manifest buildProfile: `{binary['manifest_build_profile']}`",
        f"- repo HEAD (recorded): `{provenance['source']['head_commit']}`",
        f"- repo worktree status: `{provenance['source']['worktree_status'] or '(clean)'}`",
        f"- document paragraph count (constant): {fixture['document_total_paragraph_count']}",
        f"- synthetic PNG: {fixture['image_dimensions']} sha256 `{fixture['image_sha256']}`",
        f"- created package sha256: `{fixture['created_sha256']}`",
        f"- python {env['python_version']}, zlib {env['zlib_compile_version']}, "
        f"{env['platform']}",
        f"- cpu: {env['cpu_model']} ({env['os_cpu_count']} cores), "
        f"loadavg {env['loadavg']}",
        "",
        "| scenario | family | batch steps | wall s | child cpu s | created B | export B | observed counts | ok |",
        "|---|---|---:|---:|---:|---:|---:|---|---|",
    ]
    for scenario in scenarios:
        result = scenario["result"]
        lines.append(
            f"| {scenario['name']} | {scenario['family']} | {scenario['batch_step_count']} | "
            f"{scenario['wall_seconds']:.3f} | {scenario['child_cpu_total_seconds']:.3f} | "
            f"{result.get('created_disk_bytes')} | {result.get('export_bytes')} | "
            f"{result.get('observed_query_counts')} | {'yes' if scenario['ok'] else 'NO'} |"
        )
    lines += [
        "",
        "`wall s` is the whole one-invocation wall time "
        "(create -> batch -> queries -> export -> reopen -> queries). "
        "`child cpu s` is that child's user+sys CPU for the same whole invocation.",
        "Each `control-no-batch-*` row is a *separate* invocation on the same host and "
        "filesystem state, not the same run. The difference between a count row and its "
        "control therefore includes exporting, reopening and querying a larger package; it "
        "is not isolated batch-insertion time. No speedup is claimed and no timing threshold "
        "is asserted.",
        "",
    ]
    failed = [
        f"{s['name']}: {', '.join(s['failed_checks'])}"
        for s in scenarios if not s["ok"]
    ]
    failed += [f"consistency {c['name']}: {c['detail']}" for c in consistency if not c["ok"]]
    if failed:
        lines += ["## Failing checks", ""] + [f"- {item}" for item in failed] + [""]
    _atomic_write(out_root / "summary.md", "\n".join(lines))


# --------------------------------------------------------------------------- #
# Main
# --------------------------------------------------------------------------- #
def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--binary", type=Path, default=Path(DEFAULT_BINARY),
                        help="installed release CLI to benchmark (default: %(default)s)")
    parser.add_argument("--binary-manifest", type=Path, default=None,
                        help="supplied build receipt (manifest.json schema) for a binary that "
                             "is not laid out as an installed prefix; its entry must match")
    parser.add_argument("--output-dir", type=Path, default=Path(DEFAULT_OUTPUT_DIR),
                        help="must be empty; fixtures and evidence are written here (never deleted)")
    parser.add_argument("--counts", default=",".join(str(c) for c in DEFAULT_COUNTS),
                        help="comma-separated positive, unique batch step counts (default: 1,6,24)")
    parser.add_argument("--paragraph-count", type=int, default=DEFAULT_PARAGRAPH_COUNT,
                        help="constant body paragraph count (total = 1 title + this; default: %(default)s)")
    parser.add_argument("--png-side", type=int, default=DEFAULT_PNG_SIDE,
                        help="side of the synthetic square PNG (default: %(default)s)")
    parser.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT,
                        help="per-invocation subprocess timeout in seconds (default: %(default)s)")
    parser.add_argument("--max-output-bytes", type=int, default=DEFAULT_OUTPUT_LIMIT_BYTES,
                        help="hard per-stream stdout/stderr byte budget (default: %(default)s)")
    parser.add_argument("--repeats", type=int, default=1,
                        help="repetitions per scenario (default: %(default)s)")
    parser.add_argument("--control", dest="control", action="store_true", default=True,
                        help="also run a no-batch control per family (default: on)")
    parser.add_argument("--no-control", dest="control", action="store_false")
    args = parser.parse_args()

    # ---- all parameter validation happens before any output mutation ----
    try:
        counts = parse_counts(args.counts)
        validate_parameters(
            counts=counts,
            paragraph_count=args.paragraph_count,
            png_side=args.png_side,
            timeout=args.timeout,
            repeats=args.repeats,
            output_limit=args.max_output_bytes,
        )
    except ValueError as exc:
        parser.error(str(exc))

    binary_info = binary_provenance(args.binary, args.binary_manifest)
    if binary_info["manifest_error"] is not None:
        parser.error(
            f"{binary_info['manifest_error']}; pass --binary-manifest for a matching build "
            "receipt, or install a release build"
        )

    out_root = Path(os.path.realpath(args.output_dir))
    if out_root.exists():
        if not out_root.is_dir():
            parser.error(f"--output-dir exists and is not a directory: {out_root}")
        if any(out_root.iterdir()):
            parser.error(f"--output-dir must be empty (prior evidence is never overwritten): {out_root}")
    out_root.mkdir(parents=True, exist_ok=True)

    fixtures = out_root / "fixtures"
    runs = out_root / "runs"
    fixtures.mkdir(parents=True, exist_ok=True)

    image_path = fixtures / f"object_bench_{args.png_side}px.png"
    image_bytes = synth_png(args.png_side)
    image_path.write_bytes(image_bytes)
    image_sha = sha256_bytes(image_bytes)

    paragraph_list = paragraphs(args.paragraph_count)

    provenance = {
        "binary": binary_info,
        "source": source_provenance(),
        "fixture": {
            "image_path": str(image_path),
            "image_sha256": image_sha,
            "image_bytes": len(image_bytes),
            "image_dimensions": [args.png_side, args.png_side],
            "document_total_paragraph_count": len(paragraph_list),
            "created_sha256": None,
            "body_sentence": BODY_SENTENCE,
        },
        "environment": environment_metadata(),
        "parameters": {
            "counts": counts,
            "families": list(FAMILIES),
            "timeout_seconds": args.timeout,
            "max_output_bytes": args.max_output_bytes,
            "repeats": args.repeats,
            "control": args.control,
            "paragraph_count": args.paragraph_count,
            "png_side": args.png_side,
        },
    }

    plan: list[tuple[str, int]] = []
    for family in FAMILIES:
        if args.control:
            plan.append((family, 0))
        for count in counts:
            plan.append((family, count))

    run_dirs: set[Path] = set()
    scenarios: list[dict] = []
    for family, count in plan:
        name = scenario_name(family, count)
        for repeat in range(args.repeats):
            run_dir = (runs / name / f"r{repeat + 1}").resolve()
            if run_dir in run_dirs:
                parser.error(f"duplicate evidence directory {run_dir}")
            run_dirs.add(run_dir)

            steps, meta = build_scenario(family, count, run_dir, str(image_path), paragraph_list)
            run = run_once(Path(binary_info["resolved"]), out_root, run_dir, steps, args.timeout, args.max_output_bytes)
            run["timeout_seconds"] = args.timeout
            responses, parse_error = parse_responses(run["stdout"])
            ok, summary = validate_scenario(
                run, responses, parse_error, meta, family, count, image_sha, image_path, paragraph_list
            )
            child_cpu_total = run["child_cpu_user_seconds"] + run["child_cpu_sys_seconds"]
            scenario = {
                "name": name if args.repeats == 1 else f"{name}#r{repeat + 1}",
                "scenario": name,
                "family": family,
                "batch_step_count": count,
                "repeat": repeat + 1,
                "run_dir": str(run_dir),
                "script_path": str(run_dir / "script.json"),
                "ok": ok,
                "returncode": run["returncode"],
                "timed_out": run["timed_out"],
                "stdout_exceeded": run["stdout_exceeded"],
                "stderr_exceeded": run["stderr_exceeded"],
                "output_limit_exceeded": run["output_limit_exceeded"],
                "wall_seconds": run["wall_seconds"],
                "child_cpu_user_seconds": run["child_cpu_user_seconds"],
                "child_cpu_sys_seconds": run["child_cpu_sys_seconds"],
                "child_cpu_total_seconds": child_cpu_total,
                "stdout_bytes": len(run["stdout"]),
                "stderr_bytes": len(run["stderr"]),
                "parse_error": parse_error,
                "diagnostics": [
                    d for r in (responses or []) if isinstance(r, dict)
                    for d in (r.get("diagnostics") or [])
                ],
                "batch_template": meta["batch_template"],
                "result": summary,
                "failed_checks": [c["name"] for c in summary["checks"]
                                  if not c["skipped"] and not c["ok"]],
            }
            scenarios.append(scenario)
            if provenance["fixture"]["created_sha256"] is None:
                provenance["fixture"]["created_sha256"] = summary.get("created_sha256")

            # Flush evidence after every scenario so a later failure cannot erase it.
            write_outputs(out_root, provenance, scenarios, [], complete=False)
            status = "ok" if ok else "FAIL"
            print(
                f"[{status}] {scenario['name']}: wall={scenario['wall_seconds']:.3f}s "
                f"cpu={child_cpu_total:.3f}s rc={run['returncode']} "
                f"created={summary.get('created_disk_bytes')}B "
                f"export={summary.get('export_bytes')}B "
                f"counts={summary.get('observed_query_counts')}",
                file=sys.stderr,
            )

    consistency = compute_consistency(scenarios)

    binary_after = sha256_file(Path(provenance["binary"]["resolved"]))
    provenance["binary"]["binary_sha256_after_run"] = binary_after
    provenance["binary"]["binary_unchanged_during_run"] = (
        binary_after == provenance["binary"]["binary_sha256"]
    )

    write_outputs(out_root, provenance, scenarios, consistency, complete=True)

    run_ok = (
        bool(scenarios)
        and all(s["ok"] for s in scenarios)
        and all(c["ok"] for c in consistency)
        and provenance["binary"]["binary_unchanged_during_run"]
    )
    print(
        f"\nhae-bench: {sum(1 for s in scenarios if s['ok'])}/{len(scenarios)} scenarios ok, "
        f"{sum(1 for c in consistency if c['ok'])}/{len(consistency)} consistency checks ok, "
        f"binary_unchanged={provenance['binary']['binary_unchanged_during_run']} -> {out_root}",
        file=sys.stderr,
    )
    return 0 if run_ok else 1


if __name__ == "__main__":
    sys.exit(main())
