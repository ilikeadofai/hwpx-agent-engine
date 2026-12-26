#!/usr/bin/env python3
"""Package already-built release executables. Publishes nothing.

    python3 scripts/package_release.py --target x86_64-unknown-linux-gnu \
        --bin-dir target/x86_64-unknown-linux-gnu/release --out-dir dist

Writes dist/hae-<version>-<platform>.tar.gz (or .zip on Windows) and
dist/SHA256SUMS. Standard library only; works on Linux and Windows.
"""
import argparse
import hashlib
import io
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tarfile
import time
import zipfile

import third_party_licenses

ROOT = Path(__file__).resolve().parents[1]
BINARIES = ("hae", "hae-jsonl", "hae-mcp", "hae-raster")
PLATFORMS = {
    "x86_64-unknown-linux-gnu": "linux-x86_64",
    "x86_64-pc-windows-msvc": "windows-x86_64",
}
# C runtime libraries that a fresh Windows may lack. A static CRT build imports none of them.
VC_RUNTIME = re.compile(r"(vcruntime|msvcp|msvcr|concrt|ucrtbase|api-ms-win-crt-)", re.I)


def workspace_version():
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    block = text.split("[workspace.package]", 1)[1].split("\n[", 1)[0]
    return re.search(r'^version\s*=\s*"([^"]+)"', block, re.M).group(1)


def required_glibc(data):
    """Newest GLIBC_x.y symbol version named by an ELF file, as (x, y)."""
    if data[:4] != b"\x7fELF":
        raise SystemExit("error: not an ELF executable")
    found = {tuple(int(n) for n in m.split(b".")[:2])
             for m in re.findall(rb"GLIBC_(\d+\.\d+)", data)}
    return max(found) if found else None


def imported_dlls(data):
    """DLL names in the import and delay-import tables of a 64-bit PE file."""
    pe = struct.unpack_from("<I", data, 0x3C)[0] if data[:2] == b"MZ" else 0
    if not pe or data[pe:pe + 4] != b"PE\0\0":
        raise SystemExit("error: not a Windows executable")
    sections, optional_size = struct.unpack_from("<H12xH", data, pe + 6)
    optional = pe + 24
    if struct.unpack_from("<H", data, optional)[0] != 0x20B:
        raise SystemExit("error: not a 64-bit Windows executable")
    table = [struct.unpack_from("<IIII", data, optional + optional_size + 40 * i + 8)
             for i in range(sections)]

    def offset(rva):
        for virtual_size, address, raw_size, raw in table:
            if address <= rva < address + max(virtual_size, raw_size):
                return raw + rva - address
        raise SystemExit("error: broken import table")

    names = set()
    # (directory index, descriptor size, offset of the name RVA)
    for index, size, name_at in ((1, 20, 12), (13, 32, 4)):
        rva = struct.unpack_from("<I", data, optional + 112 + 8 * index)[0]
        while rva:
            name = struct.unpack_from("<I", data, offset(rva) + name_at)[0]
            if not name:
                break
            start = offset(name)
            names.add(data[start:data.index(b"\0", start)].decode("ascii"))
            rva += size
    return sorted(names)


def run(*command):
    done = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, check=True)
    return done.stdout.decode("utf-8").strip()


def source_commit():
    if os.environ.get("GITHUB_SHA"):
        return os.environ["GITHUB_SHA"]
    try:
        dirty = " (작업 트리에 커밋하지 않은 변경 있음)" if run("git", "status", "--porcelain") else ""
        return run("git", "rev-parse", "HEAD") + dirty
    except (OSError, subprocess.CalledProcessError):
        return "unknown"


def check_binaries(binaries, windows, max_glibc):
    """Refuse a package that needs more than the documented system; return the requirement."""
    if windows:
        for name, data in binaries.items():
            extra = [d for d in imported_dlls(data) if VC_RUNTIME.match(d)]
            if extra:
                raise SystemExit("error: %s needs the Visual C++ runtime (%s); build with "
                                 "-C target-feature=+crt-static" % (name, ", ".join(extra)))
        return "Windows 10 이상 x86_64 (Visual C++ 재배포 패키지 불필요)"
    needed = max(filter(None, map(required_glibc, binaries.values())), default=None)
    if needed is None:
        return "Linux x86_64 (정적 링크)"
    if max_glibc and needed > max_glibc:
        raise SystemExit("error: the executables need glibc %d.%d, newer than the allowed %d.%d"
                         % (needed + max_glibc))
    return "Linux x86_64, glibc %d.%d 이상" % needed


def write_archive(path, top, files):
    """files: {name: (bytes, executable)}; everything goes below one folder."""
    now = time.time()
    if path.suffix == ".zip":
        with zipfile.ZipFile(str(path), "w", zipfile.ZIP_DEFLATED) as archive:
            for name, (data, _) in files.items():
                archive.writestr(zipfile.ZipInfo("%s/%s" % (top, name), time.localtime(now)[:6]),
                                 data, zipfile.ZIP_DEFLATED)
        return
    with tarfile.open(str(path), "w:gz", format=tarfile.PAX_FORMAT) as archive:
        for name, (data, executable) in files.items():
            info = tarfile.TarInfo("%s/%s" % (top, name))
            info.size, info.mtime = len(data), int(now)
            info.mode = 0o755 if executable else 0o644
            archive.addfile(info, io.BytesIO(data))


def glibc_version(text):
    major, minor = text.split(".")
    return int(major), int(minor)


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--target", required=True, choices=sorted(PLATFORMS))
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--max-glibc", type=glibc_version, metavar="X.Y",
                        help="fail when a Linux executable needs a newer glibc")
    args = parser.parse_args()

    windows = "windows" in args.target
    suffix = ".exe" if windows else ""
    version = workspace_version()
    binaries = {b + suffix: (args.bin_dir / (b + suffix)).read_bytes() for b in BINARIES}
    system = check_binaries(binaries, windows, args.max_glibc)
    for name in ("hae", "hae-jsonl", "hae-mcp"):
        reported = run(str((args.bin_dir / (name + suffix)).resolve()), "--version")
        if reported != "%s %s" % (name, version):
            raise SystemExit("error: %s reports %r, expected version %s" % (name, reported, version))

    rust_notice = Path(run("rustc", "--print", "sysroot")) / "share/doc/rust/COPYRIGHT-library.html"
    info = "\n".join(["version: " + version, "commit: " + source_commit(), "target: " + args.target,
                      "rustc: " + run("rustc", "--version"), "system: " + system, ""])
    files = {name: (data, True) for name, data in binaries.items()}
    files["설치_안내.md"] = ((ROOT / "packaging/설치_안내.md").read_bytes(), False)
    files["CHANGELOG.md"] = ((ROOT / "CHANGELOG.md").read_bytes(), False)
    files["THIRD_PARTY_LICENSES.txt"] = (third_party_licenses.generate(args.target).encode("utf-8"), False)
    files["RUST_STANDARD_LIBRARY_LICENSES.html"] = (rust_notice.read_bytes(), False)
    files["BUILD_INFO.txt"] = (info.encode("utf-8"), False)
    if (ROOT / "LICENSE").is_file():
        files["LICENSE"] = ((ROOT / "LICENSE").read_bytes(), False)
    else:
        message = "LICENSE 파일이 없습니다. 이 패키지에는 HAE 자체의 라이선스가 들어 있지 않습니다."
        print("WARNING: " + message)
        if os.environ.get("GITHUB_ACTIONS"):
            print("::warning title=LICENSE missing::" + message)

    top = "hae-%s-%s" % (version, PLATFORMS[args.target])
    args.out_dir.mkdir(parents=True, exist_ok=True)
    archive = args.out_dir / (top + (".zip" if windows else ".tar.gz"))
    write_archive(archive, top, files)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    (args.out_dir / "SHA256SUMS").write_bytes(("%s  %s\n" % (digest, archive.name)).encode("ascii"))
    print(info + "%s  %s (%d bytes)" % (digest, archive, archive.stat().st_size))


if __name__ == "__main__":
    sys.exit(main())
