#!/usr/bin/env python3
"""Independent raw-ZIP/XML oracle for `cell.setText` paragraph-count resize.

Usage:
    python3 -I tests/fixtures/editing/cell_resize_oracle.py \
        ORIGINAL.hwpx RESULT.hwpx EXPECT.json
    python3 -I tests/fixtures/editing/cell_resize_oracle.py \
        ORIGINAL.hwpx FORGED.hwpx EXPECT.json --expect-reject

The oracle reads both HWPX files as raw ZIP entries with the Python standard
library only. It does not import the engine, the fixture generator's expected
values, or any report produced by `hae-edit`/`hae-verify`. It checks:

  * every ZIP entry except the edited section is byte-identical;
  * every table's grid (table attrs, rowCnt/colCnt, cellAddr/cellSpan) and
    cell geometry (tc attributes, hp:cellSz, hp:cellMargin) are unchanged,
    including merged rowSpan/colSpan cells and nested tables;
  * every requested result cell has exactly the expected paragraph count and,
    per paragraph, the expected paraPrIDRef, selected-run charPrIDRef, text,
    and the complete p/run attribute map minus the native unqualified id;
    unknown/opaque attributes such as x:keep/x:r therefore cannot be dropped;
  * no native hp:p/hp:run id is duplicated inside a result cell;
  * non-target cells in every table and the table-carrier body paragraph keep
    their paragraph/run formatting and text.

The expected JSON is validated before comparison. A missing field is a clear
`ORACLE CONTRACT` error (exit 2), not a Python `KeyError`; an ordinary forged
candidate fails with exit 1 and a specific reason. `--expect-reject` succeeds
only for that validation-failure exit, never for usage, parse or contract
errors, so a forged test cannot pass because the oracle crashed.

The expected JSON is intentionally explicit; it is authored by the Rust test
from the request, not copied from an engine result.
"""
import hashlib
import json
import sys
import zipfile
import xml.etree.ElementTree as ET

NS = {
    "hs": "http://www.hancom.co.kr/hwpml/2011/section",
    "hp": "http://www.hancom.co.kr/hwpml/2011/paragraph",
    "hc": "http://www.hancom.co.kr/hwpml/2011/core",
}
HP = "{%s}" % NS["hp"]


def fail(msg):
    sys.stderr.write("ORACLE FAIL: %s\n" % msg)
    raise SystemExit(1)


def contract_error(msg):
    sys.stderr.write("ORACLE CONTRACT: %s\n" % msg)
    raise SystemExit(2)


REQUIRED_PARAGRAPH_FIELDS = (
    "text",
    "paraPrIDRef",
    "charPrIDRef",
    "pId",
    "runId",
    "pAttrs",
    "runAttrs",
)


def validate_expect(expect):
    """Require the full strong field set before any comparison.

    This is intentionally not a subset/optional-field mode: a shorter
    expectation is a contract error, so a test author cannot accidentally
    weaken the p/run attribute proof while the oracle still reports success.
    """
    if not isinstance(expect, dict) or not isinstance(expect.get("cells"), list):
        contract_error("expected JSON must be an object with a 'cells' array")
    for c, item in enumerate(expect["cells"]):
        if not isinstance(item, dict):
            contract_error("cells[%d] must be an object" % c)
        for key in ("row", "col"):
            if not isinstance(item.get(key), int):
                contract_error("cells[%d].%s must be an integer" % (c, key))
        table = item.get("table", 0)
        if not isinstance(table, int) or table < 0:
            contract_error("cells[%d].table must be a non-negative integer" % c)
        wanted = item.get("paragraphs")
        if not isinstance(wanted, list):
            contract_error("cells[%d].paragraphs must be an array" % c)
        for i, paragraph in enumerate(wanted):
            if not isinstance(paragraph, dict):
                contract_error(
                    "cells[%d].paragraphs[%d] must be an object" % (c, i)
                )
            missing = [f for f in REQUIRED_PARAGRAPH_FIELDS if f not in paragraph]
            if missing:
                contract_error(
                    "cells[%d].paragraphs[%d] missing required field(s) %s; "
                    "a full p/run attribute expectation is mandatory"
                    % (c, i, ", ".join(missing))
                )
    return expect


def read_zip(path):
    with zipfile.ZipFile(path) as z:
        return {i.filename: z.read(i.filename) for i in z.infolist()}


ZERO_WIDTH = set(range(0x200B, 0x2010)) | set(range(0x2060, 0x2070)) | {
    0x00AD, 0x034F, 0x061C, 0xFEFF,
} | set(range(0x180B, 0x1810)) | set(range(0x202A, 0x202F)) | set(range(0xFFF9, 0xFFFC))


def text_of(t):
    return "".join(t.itertext())


def has_visible(text):
    return any((not ch.isspace()) and ord(ch) not in ZERO_WIDTH for ch in text)


def visible_run(p):
    runs = p.findall("./hp:run", NS)
    if not runs:
        fail("paragraph has no run")
    for r in runs:
        if any(has_visible(text_of(t)) for t in r.findall("./hp:t", NS)):
            return r
    return runs[0]


def attrs_without_native_id(element):
    # The native unqualified id is the only attribute the resize removes.
    return {k: v for k, v in element.attrib.items() if k != "id"}


def paragraph_view(p):
    selected = visible_run(p)
    text = "".join(text_of(t) for t in p.findall(".//hp:t", NS))
    return {
        "text": text,
        "paraPrIDRef": p.get("paraPrIDRef"),
        "charPrIDRef": selected.get("charPrIDRef"),
        "pId": p.get("id"),
        "runId": selected.get("id"),
        "pAttrs": attrs_without_native_id(p),
        "runAttrs": attrs_without_native_id(selected),
    }


def tables(root):
    return root.findall(".//hp:tbl", NS)


def cells(table):
    out = {}
    for tr in table.findall("./hp:tr", NS):
        for tc in tr.findall("./hp:tc", NS):
            addr = tc.find("./hp:cellAddr", NS)
            span = tc.find("./hp:cellSpan", NS)
            if addr is None:
                continue
            key = (int(addr.get("rowAddr")), int(addr.get("colAddr")))
            out[key] = (tc, span)
    return out


def cell_paragraphs(tc):
    sub = tc.findall("./hp:subList", NS)
    if len(sub) != 1:
        fail("cell does not have exactly one subList")
    return sub[0].findall("./hp:p", NS)


def geometry(tc, span):
    sz = tc.find("./hp:cellSz", NS)
    margin = tc.find("./hp:cellMargin", NS)
    return {
        "rowSpan": (span.get("rowSpan") if span is not None else None),
        "colSpan": (span.get("colSpan") if span is not None else None),
        "tcAttrs": dict(tc.attrib),
        "cellSz": None if sz is None else dict(sz.attrib),
        "cellMargin": None if margin is None else dict(margin.attrib),
    }


def grid(table, cs):
    return {
        "rowCnt": table.get("rowCnt"),
        "colCnt": table.get("colCnt"),
        "cells": {"%d,%d" % k: geometry(v[0], v[1]) for k, v in cs.items()},
    }


def main(argv):
    if len(argv) != 4:
        sys.stderr.write(__doc__)
        return 2
    original = read_zip(argv[1])
    result = read_zip(argv[2])
    try:
        with open(argv[3], encoding="utf-8") as fh:
            expect = json.load(fh)
    except (OSError, ValueError) as exc:
        contract_error("cannot read expectation JSON: %s" % exc)
    validate_expect(expect)

    for name, data in original.items():
        if name == "Contents/section0.xml":
            continue
        if result.get(name) != data:
            fail("unchanged ZIP entry changed: %s" % name)
    for name in result:
        if name not in original:
            fail("unrequested ZIP entry added: %s" % name)

    old = ET.fromstring(original["Contents/section0.xml"])
    new = ET.fromstring(result["Contents/section0.xml"])
    old_tables = tables(old)
    new_tables = tables(new)
    if len(old_tables) != len(new_tables):
        fail("table count changed: %d -> %d" % (len(old_tables), len(new_tables)))

    old_grids = [grid(t, cells(t)) for t in old_tables]
    new_grids = [grid(t, cells(t)) for t in new_tables]
    for index, (old_grid, new_grid) in enumerate(zip(old_grids, new_grids)):
        if old_grid != new_grid:
            fail(
                "table %d grid/geometry changed:\nold=%r\nnew=%r"
                % (index, old_grid, new_grid)
            )
    expected_grids = expect.get("tables")
    if expected_grids is not None:
        if expected_grids != new_grids:
            fail("all-table grid/geometry does not match expected")
    elif expect.get("tableGrid") is not None and expect["tableGrid"] != new_grids[0]:
        fail("table 0 grid does not match expected")

    old_cells_by_table = [cells(t) for t in old_tables]
    new_cells_by_table = [cells(t) for t in new_tables]
    targets = {}
    for item in expect["cells"]:
        table = int(item.get("table", 0))
        key = (int(item["row"]), int(item["col"]))
        if table >= len(new_cells_by_table):
            fail("expected table %d does not exist" % table)
        targets[(table, key)] = item
        if key not in new_cells_by_table[table]:
            fail("missing result cell table=%d %r" % (table, key))
        view = [paragraph_view(p) for p in cell_paragraphs(new_cells_by_table[table][key][0])]
        wanted = item["paragraphs"]
        if len(view) != len(wanted):
            fail(
                "cell table=%d %r paragraph count %d != %d"
                % (table, key, len(view), len(wanted))
            )
        for i, (got, want) in enumerate(zip(view, wanted)):
            for field in REQUIRED_PARAGRAPH_FIELDS:
                if got[field] != want[field]:
                    fail(
                        "cell table=%d %r paragraph %d %s %r != %r"
                        % (table, key, i, field, got[field], want[field])
                    )
        ids = [p["pId"] for p in view if p["pId"]]
        if len(ids) != len(set(ids)):
            fail("cell table=%d %r duplicated native p id" % (table, key))
        rids = [p["runId"] for p in view if p["runId"]]
        if len(rids) != len(set(rids)):
            fail("cell table=%d %r duplicated native run id" % (table, key))

    # Non-target cells in every table (including nested/merged tables) must
    # keep their canonical paragraph/run view.
    for table, old_cells in enumerate(old_cells_by_table):
        new_cells = new_cells_by_table[table]
        for key, (tc, _span) in old_cells.items():
            if (table, key) in targets:
                continue
            if key not in new_cells:
                fail("non-target cell table=%d %r disappeared" % (table, key))
            before = [paragraph_view(p) for p in cell_paragraphs(tc)]
            after = [paragraph_view(p) for p in cell_paragraphs(new_cells[key][0])]
            if before != after:
                fail("non-target cell table=%d %r changed" % (table, key))

    # The body paragraph carrying the table is outside the edited cell
    # subtree; its paragraph attrs and text must be identical.
    def body_view(doc):
        ps = doc.findall("./hp:p", NS)
        return [
            {
                "text": "".join(text_of(t) for t in p.findall(".//hp:t", NS)),
                "paraPrIDRef": p.get("paraPrIDRef"),
                "keep": p.get("{urn:opaque}keep"),
            }
            for p in ps
        ]

    if body_view(old) != body_view(new):
        fail("body paragraphs outside the table changed")

    print(
        "ORACLE OK tables=%d targets=%d result_sha256=%s"
        % (
            len(new_tables),
            len(targets),
            hashlib.sha256(open(argv[2], "rb").read()).hexdigest(),
        )
    )
    return 0


if __name__ == "__main__":
    expect_reject = "--expect-reject" in sys.argv
    argv = [a for a in sys.argv if a != "--expect-reject"]
    try:
        rc = main(argv)
    except SystemExit as exc:
        rc = exc.code if isinstance(exc.code, int) else 1
    except Exception as exc:  # parse/zip/OS failure is not a forged reject
        sys.stderr.write("ORACLE ERROR: %s: %s\n" % (type(exc).__name__, exc))
        rc = 2
    if expect_reject:
        if rc == 0:
            sys.stderr.write("ORACLE FAIL: forged candidate was accepted\n")
            sys.exit(3)
        if rc != 1:
            sys.stderr.write(
                "ORACLE FAIL: expected a specific validation rejection, got rc=%d\n"
                % rc
            )
            sys.exit(4)
        sys.stderr.write("ORACLE REJECT OK\n")
        sys.exit(0)
    sys.exit(rc)
