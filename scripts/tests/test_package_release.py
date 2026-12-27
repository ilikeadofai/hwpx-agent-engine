"""Unit tests for the packaging checks; no build, network or cargo needed.

Run:
    python3 -m unittest discover -s scripts/tests
"""
import os
from pathlib import Path
import re
import struct
import subprocess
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


class InstallSteps(unittest.TestCase):
    """A reader who follows the documents literally must end up with the paths used in the later steps."""

    DOCUMENTS = ("README.md", "docs/user-guide.md", "packaging/설치_안내.md")

    def text(self, name):
        return (pr.ROOT / name).read_text(encoding="utf-8")

    @unittest.skipIf(os.name == "nt", "the Linux commands need bash")
    def test_linux_commands_create_every_example_path(self):
        top = "hae-%s-linux-x86_64" % pr.workspace_version()
        for name in self.DOCUMENTS:
            with self.subTest(name), tempfile.TemporaryDirectory() as folder:
                text = self.text(name)
                blocks = [b for b in re.findall(r"```bash\n(.*?)```", text, re.S) if "hae-*-linux-x86_64" in b
                          and "package_release.py" not in b]
                self.assertEqual(len(blocks), 1, "one block that unpacks or moves the package")
                archive = Path(folder, top + ".tar.gz")
                pr.write_archive(archive, top, {"hae-mcp": (b"x", True)})
                if name.startswith("packaging/"):  # read after unpacking
                    subprocess.run(["tar", "-xzf", str(archive)], cwd=folder, check=True)
                subprocess.run(["bash", "-euc", blocks[0].replace("/home/user", folder + "/home")],
                               cwd=folder, check=True)
                self.assertTrue(os.access(folder + "/home/hae/hae-mcp", os.X_OK))
                roots = set(re.findall(r'--(?:in|out)put-root[\s",]+/home/user(/[\w/-]+)', text))
                self.assertGreaterEqual(len(roots), 2)
                for root in roots:
                    self.assertTrue(os.path.isdir(folder + "/home" + root), root)

    def test_windows_commands_name_the_folder_inside_the_zip(self):
        for name in self.DOCUMENTS:
            with self.subTest(name):
                text = self.text(name)
                self.assertTrue(re.search(r"Rename-Item C:\\hae-[\d.]+(?:-rc\.\d+)?-windows-x86_64 hae\n"
                                          r"|Move-Item hae-[\d.]+(?:-rc\.\d+)?-windows-x86_64 C:\\hae\n", text))
                self.assertIn("New-Item -ItemType Directory -Force C:\\hwpx\\in, C:\\hwpx\\out\n", text)

    def test_example_requests_give_full_paths(self):
        # The server does not tell the assistant its folders, and refuses bare file names.
        for name in ("README.md", "packaging/설치_안내.md"):
            requests = [line for line in self.text(name).splitlines()
                        if line.startswith("> ") and ".hwpx`" in line]
            self.assertGreaterEqual(len(requests), 2)
            for request in requests:
                for path in re.findall(r"`([^`]+\.hwpx)`", request):
                    self.assertRegex(path, r"^(/home/user/|C:\\)", request)
                self.assertGreaterEqual(request.count(".hwpx`"), 2, request)


class Workflow(unittest.TestCase):
    def test_build_inputs_are_pinned(self):
        text = (pr.ROOT / ".github/workflows/release-build.yml").read_text(encoding="utf-8")
        actions = re.findall(r"uses: (\S+)", text)
        images = [i for i in re.findall(r"(?:container|image): (\S+)", text) if i != "${{"]
        self.assertTrue(actions and images)
        for action in actions:
            self.assertRegex(action, r"^[\w./-]+@[0-9a-f]{40}$")
        for image in images:
            self.assertRegex(image, r"@sha256:[0-9a-f]{64}$")


if __name__ == "__main__":
    unittest.main()
