#!/usr/bin/env python3
"""Deterministic synthetic fixture for `cell.setText` paragraph-count resize.

Usage:
    python3 -I tests/fixtures/editing/gen_cell_paragraph_resize.py OUTDIR
    python3 -I tests/fixtures/editing/gen_cell_paragraph_resize.py OUTDIR --check-determinism

The fixture is entirely synthetic. It borrows only the package skeleton helper
from `gen_editing.py` (mimetype STORED first, META-INF/container.xml, content.hpf,
header.xml). No private document is read or copied.

The single 6x3 table (rows 4-5 carry merged spans) contains cells that exercise:
  (0,0) 11 paragraphs, abstract-style donor 7 (leading empty run + visible run)
        and donor 8, distinct paraPr indent and charPr colors, native p ids
        and opaque x: keep/run attributes;
  (0,1) one paragraph for 1->3 grow;
  (0,2) three paragraphs for 3->1 shrink;
  (1,0) a native hp:tab paragraph (resize must refuse);
  (1,1) an equation paragraph (resize must refuse);
  (1,2) a nested table paragraph (resize must refuse);
  (2,0) two paragraphs sharing paraPr 0 with a body paragraph outside the table;
  (2,1) one plain paragraph for legacy exact-count compatibility plus a
        linesegarray cache entry;
  (2,2) one plain paragraph with a trailing empty run;
  (3,0) whitespace-only leading run + visible run (must select the visible run);
  (3,1) encoded-space-only leading run + visible run;
  (3,2) all blank/zero-width runs (explicit first-run fallback).
Row 4 carries a rowSpan=2/colSpan=2 merged cell covering (4,0)-(5,1) plus a
non-merged (4,2)/(5,2) remainder, so the grid is not all 1x1.
The last row also carries hp:cellSz/hp:cellMargin/hp:tc borderFillIDRef
geometry so resize byte-preservation includes table geometry, and a tail body
paragraph with a linesegarray proves the actual carrier-to-section-end cache
invalidation scope. A second body section with its own table proves section /
other-cell node-id non-aliasing.
"""
import hashlib
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
sys.dont_write_bytecode = True
import gen_editing as g  # noqa: E402


def para_pr(pid, indent):
    return (
        g.DEFAULT_PARA_PR.replace('id="0"', 'id="%d"' % pid, 1)
        .replace('<hc:intent value="0"', '<hc:intent value="%d"' % indent, 1)
    )


def char_pr(cid, color):
    return g._char_pr_xml(cid).replace(
        'textColor="#000000"', 'textColor="%s"' % color, 1
    )


def header(para_prs, char_prs, sec_cnt=1):
    body = (
        g._fontfaces_xml()
        + g._border_fills_xml()
        + '<hh:charProperties itemCnt="%d">%s</hh:charProperties>'
        % (len(char_prs), "".join(char_prs))
        + '<hh:paraProperties itemCnt="%d">%s</hh:paraProperties>'
        % (len(para_prs), "".join(para_prs))
    )
    return (
        g.DECL
        + '<hh:head %s version="1.2" secCnt="%d"><hh:refList>%s</hh:refList></hh:head>'
        % (g.root_ns(("hh", "hp", "hs", "hc")), sec_cnt, body)
    ).encode("utf-8")


def run(text, char_id, attrs=""):
    body = "<hp:t/>" if text == "" else g.T(text)
    return '<hp:run charPrIDRef="%d"%s>%s</hp:run>' % (char_id, attrs, body)


def p(inner, para_id, attrs=""):
    return '<hp:p paraPrIDRef="%d"%s>%s</hp:p>' % (para_id, attrs, inner)


def cell_abstract():
    paras = []
    for i in range(7):
        paras.append(p(run("", 100 + i), 10 + i))
    # First run is empty and intentionally carries a different charPr; the
    # visible second run must be selected as the format donor.
    paras.append(
        p(
            run("", 200) + run("초록", 107, attrs=' x:r="visible"'),
            17,
            attrs=' id="native-p7" x:keep="p7"',
        )
    )
    paras.append(p(run("주제어", 108), 18, attrs=' id="native-p8"'))
    paras.append(p(run("", 109), 19))
    paras.append(p(run("", 110), 20))
    return g._tc(0, 0, 1, 1, paras)


def cell_grow():
    return g._tc(0, 1, 1, 1, [p(run("하나", 130), 30)])


def cell_shrink():
    return g._tc(
        0,
        2,
        1,
        1,
        [
            p(run("가", 140), 40),
            p(run("나", 141), 41),
            p(run("다", 142), 42),
        ],
    )


def cell_tab():
    tab = '<hp:tab width="100" leader="0" type="0"/>'
    return g._tc(
        1,
        0,
        1,
        1,
        [p('<hp:run charPrIDRef="150"><hp:t>전%s후</hp:t></hp:run>' % tab, 50)],
    )


def cell_equation():
    return g._tc(
        1,
        1,
        1,
        1,
        [p('<hp:run charPrIDRef="160"><hp:t>수식</hp:t><hp:equation/></hp:run>', 60)],
    )


def cell_nested_table():
    inner = g._tbl(1, 1, [g._tr([g._tc(0, 0, 1, 1, [p(run("안쪽", 0), 0)])])])
    return g._tc(
        1,
        2,
        1,
        1,
        [p('<hp:run charPrIDRef="0"><hp:t>바깥</hp:t>%s</hp:run>' % inner, 0)],
    )


def cell_shared():
    return g._tc(
        2,
        0,
        1,
        1,
        [
            p(run("공유1", 0), 0, attrs=' x:keep="shared"'),
            p(run("공유2", 0), 0),
        ],
    )


def lsa():
    """Native-looking line layout cache entry (intentionally invalidated)."""
    return (
        '<hp:linesegarray><hp:lineseg textpos="0" vertpos="0" vertsize="1000"'
        ' textheight="1000" baseline="850" spacing="600" horzpos="0" flags="0"/>'
        "</hp:linesegarray>"
    )


def tc_geom(row, col, paras):
    """Cell with native border/geometry children outside hp:subList."""
    ps = "".join(paras)
    return (
        '<hp:tc borderFillIDRef="1"><hp:cellAddr rowAddr="%d" colAddr="%d"/>'
        '<hp:cellSpan rowSpan="1" colSpan="1"/>'
        '<hp:cellSz width="4000" height="1200"/>'
        '<hp:cellMargin left="141" right="141" top="141" bottom="141"/>'
        "<hp:subList>%s</hp:subList></hp:tc>" % (row, col, ps)
    )


def tc_span(row, col, row_span, col_span, paras):
    """Cell with explicit spans but no cellSz/margin, for merged-grid tests."""
    ps = "".join(paras)
    return (
        '<hp:tc borderFillIDRef="1"><hp:cellAddr rowAddr="%d" colAddr="%d"/>'
        '<hp:cellSpan rowSpan="%d" colSpan="%d"/>'
        "<hp:subList>%s</hp:subList></hp:tc>"
        % (row, col, row_span, col_span, ps)
    )


def cell_merged():
    return tc_span(4, 0, 2, 2, [p(run("병합", 0), 0)])


def cell_merged_right():
    return tc_span(4, 2, 1, 1, [p(run("옆", 0), 0)])


def cell_merged_below():
    return tc_span(5, 2, 1, 1, [p(run("아래", 0), 0)])


def cell_legacy():
    return g._tc(2, 1, 1, 1, [p(run("그대로", 0) + lsa(), 0)])


def cell_trailing_empty_run():
    return g._tc(
        2,
        2,
        1,
        1,
        [p(run("본문", 0) + run("", 3), 0)],
    )


def cell_whitespace_leading():
    return tc_geom(
        3,
        0,
        [p(run(" ", 300) + run("보임", 301), 60)],
    )


def cell_encoded_space_leading():
    return tc_geom(
        3,
        1,
        [p(run("&#x20;", 302) + run("보임2", 303), 62)],
    )


def cell_blank_zero_width():
    return tc_geom(
        3,
        2,
        [p(run("", 304) + run("  ", 305) + run("\u200b", 306), 64)],
    )


def section_two():
    table = g._tbl(
        1,
        1,
        [g._tr([g._tc(0, 0, 1, 1, [p(run("둘째 구역", 0), 0)])])],
    )
    body = g.P(g.R(g.T("둘째 본문"))) + g.P(g.R(table)) + g.P(g.R(g.T("둘째 꼬리")))
    return g.SEC(body, extra_ns=' xmlns:x="urn:opaque"')


def build_fixture():
    table = g._tbl(
        6,
        3,
        [
            g._tr([cell_abstract(), cell_grow(), cell_shrink()]),
            g._tr([cell_tab(), cell_equation(), cell_nested_table()]),
            g._tr([cell_shared(), cell_legacy(), cell_trailing_empty_run()]),
            g._tr(
                [
                    cell_whitespace_leading(),
                    cell_encoded_space_leading(),
                    cell_blank_zero_width(),
                ]
            ),
            g._tr([cell_merged(), cell_merged_right()]),
            g._tr([cell_merged_below()]),
        ],
    )
    tail = g.P(
        g.R(g.T("뒤 문단")) + lsa(),
        attrs=' x:tail="1"',
    )
    body = (
        g.P(g.R(g.T("본문 공유 문단")), attrs=' x:keep="body"')
        + g.P(g.R(table))
        + tail
    )
    section = g.SEC(body, extra_ns=' xmlns:x="urn:opaque"')
    para_ids = [
        0, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
        30, 40, 41, 42, 50, 60, 61, 62, 63, 64, 65, 66,
    ]
    color = {
        0: "#000000",
        3: "#000003",
        100: "#010000",
        101: "#010100",
        102: "#010200",
        103: "#010300",
        104: "#010400",
        105: "#010500",
        106: "#010600",
        107: "#010700",
        108: "#010800",
        109: "#010900",
        110: "#010A00",
        130: "#013000",
        140: "#014000",
        141: "#014100",
        142: "#014200",
        150: "#015000",
        160: "#016000",
        200: "#020000",
        300: "#030000",
        301: "#030100",
        302: "#030200",
        303: "#030300",
        304: "#030400",
        305: "#030500",
        306: "#030600",
    }
    para_prs = [para_pr(pid, 700 + pid) for pid in para_ids]
    char_prs = [char_pr(cid, color[cid]) for cid in sorted(color)]
    return g.build2(
        section,
        section_two(),
        header=header(para_prs, char_prs, sec_cnt=2),
    )


def main(argv):
    args = [a for a in argv[1:] if not a.startswith("--")]
    if len(args) != 1:
        sys.stderr.write(__doc__)
        return 2
    outdir = args[0]
    os.makedirs(outdir, exist_ok=True)
    data = build_fixture()
    if "--check-determinism" in argv:
        again = build_fixture()
        if data != again:
            sys.stderr.write("fixture is not deterministic\n")
            return 1
        print("determinism OK (%d bytes)" % len(data))
    path = os.path.join(outdir, "cell_paragraph_resize.hwpx")
    with open(path, "wb") as fh:
        fh.write(data)
    meta = {
        "schema": 1,
        "fixture": "cell_paragraph_resize.hwpx",
        "sha256": hashlib.sha256(data).hexdigest(),
        "bytes": len(data),
        "provenance": {
            "synthetic": True,
            "privateDocument": False,
            "packageSkeleton": "tests/fixtures/adversarial/valid_base.hwpx (skeleton only)",
            "generator": "tests/fixtures/editing/gen_cell_paragraph_resize.py",
            "deterministic": "fixed 1980-01-01 timestamps, sorted ids, zlib level 9",
        },
        "cells": {
            "0,0": "11 paragraphs; donors 7 (leading empty run + visible run) and 8",
            "0,1": "1 paragraph; grow to 3",
            "0,2": "3 paragraphs; shrink to 1",
            "1,0": "native tab; resize refusal",
            "1,1": "equation; resize refusal",
            "1,2": "nested table; resize refusal",
            "2,0": "shared paraPr 0 with body paragraph outside the table",
            "2,1": "legacy exact-count compatibility + linesegarray cache",
            "2,2": "trailing empty run",
            "3,0": "whitespace-only leading run, visible second run",
            "3,1": "encoded-space leading run, visible second run",
            "3,2": "empty/whitespace/zero-width runs fallback to first run",
            "4,0": "merged cell rowSpan=2 colSpan=2 covering rows 4-5 cols 0-1",
            "4,2": "non-merged cell in the merged row",
            "5,2": "non-merged remainder below the merged cell",
            "geometry": "row 3 carries borderFillIDRef/cellSz/cellMargin",
            "cache": "a tail body paragraph carries linesegarray",
            "sections": "two body sections; section1 has its own table",
        },
    }
    with open(
        os.path.join(outdir, "cell_paragraph_resize.provenance.json"), "w", encoding="utf-8"
    ) as fh:
        json.dump(meta, fh, ensure_ascii=False, indent=2, sort_keys=True)
        fh.write("\n")
    print("wrote %s (%d bytes)" % (path, len(data)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
