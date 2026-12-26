"""Unit tests for the packaging checks; no build, network or cargo needed.

Run:
    python3 -m unittest discover -s scripts/tests
"""
from pathlib import Path
import struct
import sys
import tarfile
import tempfile
import unittest
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import package_release as pr  # noqa: E402
import third_party_licenses as tpl  # noqa: E402


def pe_with_imports(*names):
    """Smallest 64-bit PE image whose import table lists `names` (one section, RVA 0x1000 = file 0x400)."""
    head = bytearray(0x400)
    head[0:2] = b"MZ"
    struct.pack_into("<I", head, 0x3C, 0x80)
    head[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<HH", head, 0x84, 0x8664, 1)
    struct.pack_into("<H", head, 0x94, 240)
    optional = 0x98
    struct.pack_into("<H", head, optional, 0x20B)
    struct.pack_into("<I", head, optional + 112 + 8, 0x1000)
    struct.pack_into("<IIII", head, optional + 240 + 8, 0x1000, 0x1000, 0x1000, 0x400)
    strings_at = 20 * (len(names) + 1)
    table, strings = b"", b""
    for name in names:
        table += struct.pack("<IIIII", 0, 0, 0, 0x1000 + strings_at + len(strings), 0)
        strings += name.encode() + b"\0"
    return bytes(head) + (table + bytes(20) + strings).ljust(0x1000, b"\0")


class BinaryChecks(unittest.TestCase):
    def test_windows_runtime_import_is_refused(self):
        clean = pe_with_imports("KERNEL32.dll", "api-ms-win-core-synch-l1-2-0.dll")
        self.assertEqual(pr.imported_dlls(clean), ["KERNEL32.dll", "api-ms-win-core-synch-l1-2-0.dll"])
        self.assertIn("Windows", pr.check_binaries({"hae.exe": clean}, True, None))
        for dll in ("VCRUNTIME140.dll", "api-ms-win-crt-heap-l1-1-0.dll"):
            with self.assertRaisesRegex(SystemExit, dll):
                pr.check_binaries({"hae.exe": clean, "hae-mcp.exe": pe_with_imports(dll)}, True, None)
        with self.assertRaises(SystemExit):
            pr.imported_dlls(b"\x7fELF" + bytes(100))

    def test_glibc_requirement_is_the_newest_and_can_be_capped(self):
        old = b"\x7fELF GLIBC_2.9\0GLIBC_2.2.5\0"
        new = b"\x7fELF GLIBC_2.9\0GLIBC_2.31\0"
        self.assertEqual(pr.required_glibc(old), (2, 9))
        self.assertIn("glibc 2.31", pr.check_binaries({"a": old, "b": new}, False, (2, 31)))
        with self.assertRaisesRegex(SystemExit, "2.31"):
            pr.check_binaries({"a": old, "b": new}, False, (2, 30))


class Archives(unittest.TestCase):
    def test_both_formats_keep_korean_names_and_linux_execute_bits(self):
        files = {"hae": (b"x", True), "설치_안내.md": ("안내".encode(), False)}
        with tempfile.TemporaryDirectory() as folder:
            tar_path, zip_path = Path(folder, "p.tar.gz"), Path(folder, "p.zip")
            pr.write_archive(tar_path, "top", files)
            pr.write_archive(zip_path, "top", files)
            with tarfile.open(str(tar_path)) as t:
                self.assertEqual({m.name: m.mode for m in t}, {"top/hae": 0o755, "top/설치_안내.md": 0o644})
            with zipfile.ZipFile(str(zip_path)) as z:
                self.assertEqual(z.namelist(), ["top/hae", "top/설치_안내.md"])


class Licenses(unittest.TestCase):
    def crate(self, root, name, version, text):
        folder = Path(root, name + "-" + version)
        folder.mkdir()
        if text:
            (folder / "LICENSE-MIT").write_text(text, encoding="utf-8")
        return {"name": name, "version": version, "license": "MIT", "repository": None,
                "manifest_path": str(folder / "Cargo.toml")}

    def test_missing_text_uses_a_sibling_version_or_stops(self):
        with tempfile.TemporaryDirectory() as root:
            old, new = self.crate(root, "a", "1.0.0", None), self.crate(root, "a", "2.0.0", "MIT text of a")
            rows = tpl.collect([old, new])
            self.assertIn("taken from a 2.0.0", rows[0][1])
            self.assertEqual(rows[1][1], "")
            with self.assertRaisesRegex(SystemExit, "b 1.0.0"):
                tpl.collect([old, new, self.crate(root, "b", "1.0.0", None)])


if __name__ == "__main__":
    unittest.main()
