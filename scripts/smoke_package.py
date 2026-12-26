#!/usr/bin/env python3
"""Check a packaged HAE the way a new user would meet it.

    python3 smoke_package.py hae-<version>-<platform>.(tar.gz|zip) [--sums SHA256SUMS]

Unpacks into a fresh folder, then uses only the unpacked files: --version,
doctor, default folders, and create -> insert table -> export -> reopen ->
compare text through both `hae` and `hae-mcp` (stdio). Needs no Rust, no
repository and no renderer. Standard library only; Linux and Windows.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import xml.etree.ElementTree as ET
import zipfile

WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
TIMEOUT = 120
HP = "{http://www.hancom.co.kr/hwpml/2011/paragraph}"
PARAGRAPHS = ["첫 문단입니다.", "Second paragraph"]
CELLS = [["항목", "값"], ["길이", "12 cm"]]
TABLE = {"position": "after", "rows": 2, "columns": 2, "width": 28000, "rowHeight": 2400, "cells": CELLS}
EXPECTED = sorted(PARAGRAPHS + [c for row in CELLS for c in row])
DOCUMENTS = ("설치_안내.md", "CHANGELOG.md", "THIRD_PARTY_LICENSES.txt",
             "RUST_STANDARD_LIBRARY_LICENSES.html", "BUILD_INFO.txt")


def check(name, ok, detail=""):
    if not ok:
        raise SystemExit("FAIL %s: %s" % (name, str(detail)[:3000]))
    print("ok   " + name, flush=True)


def clean_environment():
    """No HAE_* settings and only system folders on PATH, so nothing outside the package helps."""
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("HAE_", "CARGO", "RUST"))}
    for key in [k for k in env if k.upper() == "PATH"]:
        del env[key]
    if WINDOWS:
        root = os.environ.get("SystemRoot", r"C:\Windows")
        env["PATH"] = root + r"\System32;" + root
    else:
        env["PATH"] = "/usr/bin:/bin"
    return env


def verify_checksum(archive, sums):
    listed = dict(reversed(line.split(None, 1)) for line in sums.read_text("ascii").splitlines() if line)
    check("SHA256SUMS", listed.get(archive.name) == hashlib.sha256(archive.read_bytes()).hexdigest(), listed)


def unpack(archive, into):
    name = re.sub(r"\.(tar\.gz|zip)$", "", archive.name)
    if archive.suffix == ".zip":
        with zipfile.ZipFile(str(archive)) as z:
            members = z.namelist()
            z.extractall(str(into))
    else:
        with tarfile.open(str(archive)) as t:
            members = t.getnames()
            safe = {"filter": "data"} if hasattr(tarfile, "data_filter") else {}
            t.extractall(str(into), **safe)
    check("archive holds one folder", {m.split("/")[0] for m in members} == {name}, members)
    return into / name


def texts_in_file(path):
    """Paragraph texts read straight from the XML, independent of the engine."""
    with zipfile.ZipFile(str(path)) as z:
        section = ET.fromstring(z.read("Contents/section0.xml"))
    found = []
    for paragraph in section.iter(HP + "p"):
        text = "".join(t.text or "" for run in paragraph.findall(HP + "run") for t in run.findall(HP + "t"))
        if text:
            found.append(text)
    return sorted(found)


def texts_in_query(result):
    # U+FFFC stands for the table inside the paragraph that carries it.
    texts = (m["text"].replace("\ufffc", "") for m in result["matches"])
    return sorted(t for t in texts if t)


class Package:
    def __init__(self, home, work):
        self.home, self.work, self.env = home, work, clean_environment()

    def run(self, program, *args):
        return subprocess.run([str(self.home / (program + EXE))] + [str(a) for a in args],
                              cwd=str(self.work), env=self.env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=TIMEOUT)

    def roots(self):
        return ["--input-root", self.work, "--output-root", self.work]


def check_basics(package, version):
    for name in DOCUMENTS:
        check("contains " + name, (package.home / name).is_file())
    for program in ("hae", "hae-jsonl", "hae-mcp"):
        done = package.run(program, "--version")
        check(program + " --version", done.stdout.decode().strip() == "%s %s" % (program, version), done)
    # The PNG worker has no --version; its own refusal (no arguments, or no isolation on Windows) proves it starts.
    done = package.run("hae-raster")
    check("hae-raster starts", done.returncode == 2 and done.stderr.startswith(b"hae-raster: "), done)

    for label, roots in (("given folders", package.roots()), ("default folders", [])):
        done = package.run("hae-mcp", "doctor", *roots)
        report = json.loads(done.stdout.decode("utf-8"))
        checks = report["checks"]
        # Without a preview renderer the whole report is ok:false (exit 1); editing needs only the folders.
        check("doctor, " + label, report["version"] == version and done.returncode in (0, 1)
              and checks["inputRoot"]["ok"] and checks["outputRoot"]["ok"], report)
        check("doctor finds the packaged hae-raster, " + label, checks["raster"]["ok"], checks["raster"])
    done = package.run("hae", "run", "--command", "command.list")
    check("command.list without folders", done.returncode == 0 and json.loads(done.stdout.decode("utf-8"))["ok"],
          done)


def check_cli(package):
    created, edited, undone = (package.work / n for n in ("새 문서.hwpx", "편집본.hwpx", "되돌림.hwpx"))
    steps = [
        {"command": "document.create", "params": {"path": str(created), "title": "설치 확인", "paragraphs": PARAGRAPHS}},
        {"command": "document.open", "params": {"path": str(created)}},
        {"command": "element.query", "params": {"kind": "paragraph", "textContains": PARAGRAPHS[1]}},
        {"command": "table.insert", "expectedVersion": "$revision",
         "params": dict(TABLE, target="$lastMatchNodeId")},
        {"command": "document.export", "params": {"path": str(edited)}},
        {"command": "history.undo", "expectedVersion": "$revision"},
        {"command": "document.export", "params": {"path": str(undone)}},
        {"command": "document.close"},
        {"command": "document.open", "params": {"path": str(edited)}},
        {"command": "element.query", "params": {"kind": "paragraph", "includeText": True}},
    ]
    script = package.work / "단계.json"
    script.write_bytes(json.dumps(steps, ensure_ascii=False).encode("utf-8"))
    done = package.run("hae", "script", *(package.roots() + [script]))
    check("hae script", done.returncode == 0, done.stderr.decode("utf-8", "replace"))
    responses = json.loads(done.stdout.decode("utf-8"))
    check("hae: reopened text", texts_in_query(responses[-1]["result"]) == EXPECTED, responses[-1])
    check("hae: text in the saved file", texts_in_file(edited) == EXPECTED, texts_in_file(edited))
    check("hae: undo restores the exact bytes", undone.read_bytes() == created.read_bytes())


class Mcp:
    """One JSON-RPC message per line. A timer kills a stuck server, so reads can simply block."""

    def __init__(self, package):
        self.log = tempfile.TemporaryFile()
        self.process = subprocess.Popen(
            [str(package.home / ("hae-mcp" + EXE))] + [str(a) for a in package.roots()],
            cwd=str(package.work), env=package.env,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log)
        self.timer = threading.Timer(TIMEOUT, self.process.kill)
        self.timer.daemon = True
        self.timer.start()
        self.last_id = 0

    def send(self, message):
        self.process.stdin.write(json.dumps(dict(message, jsonrpc="2.0"), ensure_ascii=False).encode("utf-8") + b"\n")
        self.process.stdin.flush()

    def request(self, method, params):
        self.last_id += 1
        self.send({"id": self.last_id, "method": method, "params": params})
        line = self.process.stdout.readline()
        if not line:
            self.log.seek(0)
            raise SystemExit("FAIL hae-mcp stopped: " + self.log.read().decode("utf-8", "replace"))
        reply = json.loads(line.decode("utf-8"))
        if reply.get("id") != self.last_id or "result" not in reply:
            raise SystemExit("FAIL %s: %s" % (method, reply))
        return reply["result"]

    def tool(self, name, **arguments):
        result = self.request("tools/call", {"name": name, "arguments": arguments})
        envelope = result.get("structuredContent", {})
        check("hae-mcp: " + name, not result.get("isError") and envelope.get("ok"), result)
        return envelope["result"]

    def close(self):
        self.process.stdin.close()
        code = self.process.wait(TIMEOUT)
        self.timer.cancel()
        self.process.stdout.close()
        self.log.close()
        return code


def check_mcp(package, version):
    created, edited = package.work / "mcp 새 문서.hwpx", package.work / "mcp 편집본.hwpx"
    server = Mcp(package)
    try:
        hello = server.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                              "clientInfo": {"name": "smoke-package", "version": "1"}})
        check("hae-mcp: initialize", hello["serverInfo"]["version"] == version, hello)
        server.send({"method": "notifications/initialized"})
        tools = {t["name"] for t in server.request("tools/list", {})["tools"]}
        check("hae-mcp: tools/list", {"document_open", "table_insert", "document_export"} <= tools, tools)
        server.tool("document_create", path=str(created), title="설치 확인", paragraphs=PARAGRAPHS)
        revision = server.tool("document_open", path=str(created))["revision"]
        anchor = server.tool("element_query", kind="paragraph", textContains=PARAGRAPHS[1])["matches"][0]["nodeId"]
        server.tool("table_insert", expectedVersion=revision, target=anchor, **TABLE)
        server.tool("document_export", path=str(edited))
        server.tool("document_close")
        server.tool("document_open", path=str(edited))
        found = texts_in_query(server.tool("element_query", kind="paragraph", includeText=True))
        check("hae-mcp: reopened text", found == EXPECTED, found)
        check("hae-mcp: text in the saved file", texts_in_file(edited) == EXPECTED, texts_in_file(edited))
        check("hae-mcp: clean exit", server.close() == 0)
    finally:
        server.process.kill()
        server.timer.cancel()


def main():
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="backslashreplace")
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("archive", type=Path)
    parser.add_argument("--sums", type=Path, help="SHA256SUMS file to check the archive against")
    args = parser.parse_args()
    archive = args.archive.resolve()
    version = re.match(r"hae-(.+)-(linux|windows)-x86_64\.(tar\.gz|zip)$", archive.name)
    if not version:
        parser.error("unexpected archive name: " + archive.name)
    version = version.group(1)
    if args.sums:
        verify_checksum(archive, args.sums)
    # realpath: the engine takes plain long paths, while %TEMP% may be a short 8.3 name.
    base = Path(os.path.realpath(tempfile.mkdtemp(prefix="hae-smoke-")))
    try:
        work = base / "작업 폴더"
        work.mkdir()
        package = Package(unpack(archive, base), work)
        print((package.home / "BUILD_INFO.txt").read_text("utf-8"), flush=True)
        check_basics(package, version)
        check_cli(package)
        check_mcp(package, version)
    finally:
        shutil.rmtree(str(base), ignore_errors=True)
    print("PASS " + archive.name)


if __name__ == "__main__":
    sys.exit(main())
