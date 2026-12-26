#!/usr/bin/env python3
"""Unit tests for the raw-ZIP cell resize oracle contract.

These tests are Python-only. They do not import the Rust engine or use an
engine-produced expectation. The full-fixture positive derives the complete
p/run attribute view from the fixture's raw XML and asks the oracle to accept
the fixture as its own result; the minimal-expectation test proves a short
expectation is a clear `ORACLE CONTRACT` error, not a `KeyError`.
"""
import json
import os
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
ORACLE = os.path.join(HERE, "cell_resize_oracle.py")
GENERATOR = os.path.join(HERE, "gen_cell_paragraph_resize.py")

NS = {
    "hs": "http://www.hancom.co.kr/hwpml/2011/section",
    "hp": "http://www.hancom.co.kr/hwpml/2011/paragraph",
}
ZERO_WIDTH = set(range(0x200B, 0x2010)) | set(range(0x2060, 0x2070)) | {
    0x00AD,
    0x034F,
    0x061C,
    0xFEFF,
} | set(range(0x180B, 0x1810)) | set(range(0x202A, 0x202F)) | set(range(0xFFF9, 0xFFFC))


def text_of(element):
    return "".join(element.itertext())


def visible(text):
    return any((not ch.isspace()) and ord(ch) not in ZERO_WIDTH for ch in text)


def selected_run(paragraph):
    runs = paragraph.findall("./hp:run", NS)
    for run in runs:
        if any(visible(text_of(t)) for t in run.findall("./hp:t", NS)):
            return run
    return runs[0]


def attrs_without_native_id(element):
    return {key: value for key, value in element.attrib.items() if key != "id"}


def paragraph_view(paragraph):
    run = selected_run(paragraph)
    return {
        "text": "".join(text_of(t) for t in paragraph.findall(".//hp:t", NS)),
        "paraPrIDRef": paragraph.get("paraPrIDRef"),
        "charPrIDRef": run.get("charPrIDRef"),
        "pId": paragraph.get("id"),
        "runId": run.get("id"),
        "pAttrs": attrs_without_native_id(paragraph),
        "runAttrs": attrs_without_native_id(run),
    }


def table_cells(table):
    out = []
    for row in table.findall("./hp:tr", NS):
        for cell in row.findall("./hp:tc", NS):
            address = cell.find("./hp:cellAddr", NS)
            if address is not None:
                out.append((int(address.get("rowAddr")), int(address.get("colAddr")), cell))
    return out


def expectation_for_whole_fixture(section):
    root = ET.fromstring(section)
    tables = root.findall(".//hp:tbl", NS)
    cells = []
    for table_index, table in enumerate(tables):
        for row, col, cell in table_cells(table):
            sub = cell.findall("./hp:subList", NS)
            assert len(sub) == 1
            cells.append(
                {
                    "table": table_index,
                    "row": row,
                    "col": col,
                    "paragraphs": [
                        paragraph_view(paragraph)
                        for paragraph in sub[0].findall("./hp:p", NS)
                    ],
                }
            )
    return {"cells": cells}


class OracleContractTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory(prefix="cell-resize-oracle-")
        subprocess.run(
            [sys.executable, "-I", GENERATOR, cls.tmp.name, "--check-determinism"],
            check=True,
            capture_output=True,
            text=True,
        )
        cls.fixture = os.path.join(cls.tmp.name, "cell_paragraph_resize.hwpx")
        with zipfile.ZipFile(cls.fixture) as archive:
            cls.section = archive.read("Contents/section0.xml").decode("utf-8")

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def run_oracle(self, result, expect_path, *extra):
        return subprocess.run(
            [sys.executable, "-I", ORACLE, self.fixture, result, expect_path, *extra],
            capture_output=True,
            text=True,
        )

    def test_full_fixture_all_cells_positive(self):
        expect = expectation_for_whole_fixture(self.section)
        self.assertGreaterEqual(len(expect["cells"]), 13)
        path = os.path.join(self.tmp.name, "expect-all.json")
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(expect, handle, ensure_ascii=False, indent=2, sort_keys=True)
        run = self.run_oracle(self.fixture, path)
        self.assertEqual(run.returncode, 0, run.stderr + run.stdout)
        self.assertIn("ORACLE OK", run.stdout)

    def test_minimal_expectation_is_a_contract_error_not_keyerror(self):
        expect = {
            "cells": [
                {
                    "row": 0,
                    "col": 0,
                    "paragraphs": [
                        {"text": "초록", "paraPrIDRef": "17", "charPrIDRef": "107"}
                    ],
                }
            ]
        }
        path = os.path.join(self.tmp.name, "expect-minimal.json")
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(expect, handle, ensure_ascii=False)
        run = self.run_oracle(self.fixture, path)
        self.assertEqual(run.returncode, 2, run.stderr + run.stdout)
        self.assertIn("ORACLE CONTRACT", run.stderr)
        self.assertIn("pId", run.stderr)
        self.assertIn("runId", run.stderr)
        self.assertNotIn("KeyError", run.stderr)

    def test_expect_reject_does_not_treat_a_contract_error_as_rejection(self):
        expect = {"cells": [{"row": 0, "col": 0, "paragraphs": [{"text": "x"}]}]}
        path = os.path.join(self.tmp.name, "expect-bad-reject.json")
        with open(path, "w", encoding="utf-8") as handle:
            json.dump(expect, handle, ensure_ascii=False)
        run = self.run_oracle(self.fixture, path, "--expect-reject")
        self.assertNotEqual(run.returncode, 0, run.stderr + run.stdout)
        self.assertIn("expected a specific validation rejection", run.stderr)


if __name__ == "__main__":
    unittest.main()
