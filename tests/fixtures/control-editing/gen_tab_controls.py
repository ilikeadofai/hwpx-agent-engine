#!/usr/bin/env python3
"""Deterministic generator for tests/fixtures/control-editing/tab-controls.hwpx.

Provenance:
- package skeleton (mimetype, container, content.hpf) comes from
  tests/fixtures/adversarial/valid_base.hwpx (synthetic, recorded by hash);
- header.xml comes from tests/fixtures/editing/fields.hwpx (synthetic) with a
  minimal hh:tabProperties/ hh:tabPr id="0" resource inserted so paraPr 0's
  tabPrIDRef is backed by an actual resource;
- section0.xml is written here. Native tabs carry the complete
  width/leader/type attribute set observed in real Hancom HWPX documents
  (e.g. the public corpus sample <hp:tab width="17283" leader="3" type="2"/>).
No user document or proprietary SDK input is read.

The ZIP writer fixes entry order and 1980-01-01 timestamps, so two runs are
byte-identical. Run with no arguments to write the fixture and its provenance
JSON next to this script; --check verifies the existing bytes instead.
"""
import hashlib
import json
import sys
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BASE = ROOT / "tests/fixtures/adversarial/valid_base.hwpx"
HEADER_SOURCE = ROOT / "tests/fixtures/editing/fields.hwpx"
OUT = HERE / "tab-controls.hwpx"
PROVENANCE = HERE / "tab-controls.provenance.json"

BASE_SHA256 = "dae21f6a4e7cc7a78954e056f671bd245f6f7c5d3e6898ff3687ec62732d34d2"
HEADER_SOURCE_SHA256 = "054206f541f390e0301261934adf2734c8768f13d448b2226d9579fc28a94495"
TAB = '<hp:tab width="17283" leader="3" type="2"/>'
TAB_PROPERTIES = (
    '<hh:tabProperties itemCnt="1">'
    '<hh:tabPr id="0" autoTabLeft="0" autoTabRight="0"/>'
    "</hh:tabProperties>"
)
SECTION = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes" ?>'
    '<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" '
    'xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" '
    'xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core" '
    'xmlns:x="urn:example:control-editing">'
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0">'
    f"<hp:t>  1. 중간 제목{TAB}</hp:t></hp:run></hp:p>"
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>SECOND</hp:t></hp:run></hp:p>'
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>a{TAB}<hp:lineBreak/>b</hp:t></hp:run></hp:p>'
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>{TAB}</hp:t></hp:run></hp:p>'
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>A&#9;B</hp:t></hp:run></hp:p>'
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>plain</hp:t></hp:run></hp:p>'
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>FIELD</hp:t>'
    '<hp:fieldBegin id="1"/><hp:t>V</hp:t><hp:fieldEnd id="1"/></hp:run></hp:p>'
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>R</hp:t></hp:run>'
    f'<hp:run charPrIDRef="1"><hp:t>{TAB}</hp:t></hp:run>'
    '<hp:run charPrIDRef="0"><hp:t>Z</hp:t></hp:run></hp:p>'
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t><![CDATA[CD]]>{TAB}</hp:t></hp:run></hp:p>'
    # F7: combining sequence followed by a tab; 2 graphemes, 3 codepoints.
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>e&#x301;{TAB}</hp:t></hp:run></hp:p>'
    # F7: the same text with a comment barrier at codepoint 3.
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>e&#x301;{TAB}<!--c--></hp:t></hp:run></hp:p>'
    # F8: uninterpreted hp:t attribute.
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t x:k="opaque">a{TAB}b</hp:t></hp:run></hp:p>'
    # F8: lexical barrier immediately after the tab.
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>a{TAB}<!--c-->b</hp:t></hp:run></hp:p>'
    # F8/F9: foreign run-level control.
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>Q</hp:t><x:obj/></hp:run></hp:p>'
    # F9: literal U+FFFC is text, not a native control ordinal.
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>A\ufffcB</hp:t></hp:run></hp:p>'
    # F7: astral emoji before a tab (surrogate pair in UTF-16, one scalar).
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>\U0001f642{TAB}</hp:t></hp:run></hp:p>'
    # F11.4: leading hp:ctrl wrapper; text before it is not supported.
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:ctrl><hp:colPr/></hp:ctrl>'
    "<hp:t>L</hp:t></hp:run></hp:p>"
    # F11.5: combining mark immediately after the tab.
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>a{TAB}\u0301b</hp:t></hp:run></hp:p>'
    # F8: an allowed hp:t attribute must not be treated as opaque.
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t charPrIDRef="0">ok{TAB}</hp:t></hp:run></hp:p>'
    # F8: CDATA barrier immediately before a tab (before-side anchor refusal).
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>a<![CDATA[x]]>{TAB}b</hp:t></hp:run></hp:p>'
    # F1/F7 (r4): a control-only paragraph with no text element. The save gate
    # must refuse text before this leading hp:ctrl even through its all-control
    # insert fast path.
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:ctrl><hp:colPr/></hp:ctrl>'
    "</hp:run></hp:p>"
    # F7 (r4): hp:ctrl nested inside hp:t is not valid owned grammar. Both the
    # editor and the independent gate must refuse touching or inserting before
    # it; the trailing side stays a plain paragraph-edge append.
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>'
    "<hp:ctrl><hp:colPr/></hp:ctrl>N</hp:t></hp:run></hp:p>"
    # F4 (r4): a literal TAB character in text (distinct from &#9; and from a
    # native hp:tab). It is a text scalar with an exact raw span.
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>RAW\tTAB</hp:t></hp:run></hp:p>'
    # F3 (r4): mixed &#xAC00; / &amp; / &lt; / CDATA / encoded &#9; / native tab
    # in one hp:t plus a run-level field marker. Byte cases must preserve every
    # neighbour outside the covered range.
    '<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>'
    "&#xAC00;&amp;&lt;<![CDATA[ <raw> & ]]>&#9;"
    f"{TAB}T</hp:t><hp:fieldBegin id=\"9\"/><hp:fieldEnd id=\"9\"/></hp:run></hp:p>"
    # F2 (r4): deterministic actual control counts at the 64-anchor page edge.
    # 63/64 must not truncate; 65/70 must page 64 ordinals 0..63 and set the
    # truncation flag. Geometry/provenance is the same canonical TAB as above.
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>B63{TAB * 63}</hp:t></hp:run></hp:p>'
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>B64{TAB * 64}</hp:t></hp:run></hp:p>'
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>B65{TAB * 65}</hp:t></hp:run></hp:p>'
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>B70{TAB * 70}</hp:t></hp:run></hp:p>'
    # F9 (r4): leading native tab (not hp:ctrl) stays available on both sides.
    f'<hp:p paraPrIDRef="0"><hp:run charPrIDRef="0"><hp:t>{TAB}LEAD</hp:t></hp:run></hp:p>'
    "</hs:sec>"
)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def package() -> tuple[bytes, dict]:
    base_bytes = BASE.read_bytes()
    header_zip_bytes = HEADER_SOURCE.read_bytes()
    if sha256(base_bytes) != BASE_SHA256:
        raise SystemExit("base fixture hash changed: " + BASE_SHA256)
    if sha256(header_zip_bytes) != HEADER_SOURCE_SHA256:
        raise SystemExit("header source hash changed: " + HEADER_SOURCE_SHA256)
    with zipfile.ZipFile(HEADER_SOURCE) as header_zip:
        header_bytes = header_zip.read("Contents/header.xml")
    base = zipfile.ZipFile(BASE)
    entries = []
    for info in base.infolist():
        entries.append((info.filename, base.read(info.filename), info.compress_type))
    base.close()
    names = [name for name, _, _ in entries]
    expected = [
        "mimetype",
        "META-INF/container.xml",
        "Contents/content.hpf",
        "Contents/header.xml",
        "Contents/section0.xml",
    ]
    if names != expected:
        raise SystemExit(f"unexpected base entry order: {names}")
    header = header_bytes.decode("utf-8")
    needle = "</hh:refList>"
    if header.count(needle) != 1 or "<hh:tabProperties" in header:
        raise SystemExit("unexpected header shape")
    header = header.replace(needle, TAB_PROPERTIES + needle, 1)
    if 'paraPr id="0" tabPrIDRef="0"' not in header:
        raise SystemExit("paraPr 0 does not reference tabPr 0")
    section = SECTION.encode("utf-8")
    payload = {
        "mimetype": entries[0][1],
        "META-INF/container.xml": entries[1][1],
        "Contents/content.hpf": entries[2][1],
        "Contents/header.xml": header.encode("utf-8"),
        "Contents/section0.xml": section,
    }
    import io

    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, _, method in entries:
            info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            info.compress_type = method
            info.external_attr = 0o644 << 16
            z.writestr(info, payload[name])
    data = buf.getvalue()
    provenance = {
        "generator": Path(__file__).name,
        "base": {
            "path": BASE.relative_to(ROOT).as_posix(),
            "sha256": sha256(base_bytes),
        },
        "header_source": {
            "path": HEADER_SOURCE.relative_to(ROOT).as_posix(),
            "sha256": sha256(header_zip_bytes),
            "header_entry_sha256": sha256(header_bytes),
            "edit": "inserted hh:tabProperties itemCnt=1 with hh:tabPr id=0",
        },
        "tab_attributes": {
            "width": "17283",
            "leader": "3",
            "type": "2",
            "provenance": "public corpus sample shape cited in tab-control-independent-review-r1; copied, not synthesized",
        },
        "entries": {
            name: {"bytes": len(payload[name]), "sha256": sha256(payload[name])}
            for name in expected
        },
        "package": {"bytes": len(data), "sha256": sha256(data)},
    }
    return data, provenance


def main() -> int:
    data, provenance = package()
    if "--check" in sys.argv[1:]:
        if OUT.read_bytes() != data:
            print("fixture differs", file=sys.stderr)
            return 1
        if json.loads(PROVENANCE.read_text()) != provenance:
            print("provenance differs", file=sys.stderr)
            return 1
        print(f"fixture and provenance OK ({len(data)} bytes)")
        return 0
    OUT.write_bytes(data)
    PROVENANCE.write_text(
        json.dumps(provenance, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    print(f"wrote {OUT.relative_to(ROOT)} ({len(data)} bytes, sha256 {sha256(data)})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
