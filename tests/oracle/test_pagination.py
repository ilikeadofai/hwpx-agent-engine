"""Independent oracle coverage for paragraph.format pagination booleans.

Hand-authored synthetic documents only (built on the shared fixtures), with
explicitly substituted expected candidates. No Rust source and no oracle
prediction is used to author expectations: every candidate below is written by
hand from the request plus the original bytes.

Feature: the optional flat booleans keepWithNext / keepLines / widowOrphan /
pageBreakBefore on the existing paragraph.format operation. They reuse the
paraPr clone/reuse/repoint machinery and only overwrite the requested
hh:breakSetting attribute value spans with 1/0.
"""
import copy
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from oracle import BREAK_FLAGS, Package, check
from fixtures import (CACHE, HEADER, P0, P1, P2, P3, P4, SECTION, archive,
                      entries, request, unpack)

HH = 'http://www.hancom.co.kr/hwpml/2011/head'
PARAS = (P0, P1, P2, P3, P4)
# Canonical attribute spelling/order of a real hh:breakSetting.
BREAK_ORDER = (('breakLatinWord', 'KEEP_WORD'), ('breakNonLatinWord', 'BREAK_WORD'),
               ('widowOrphan', '0'), ('keepWithNext', '0'), ('keepLines', '0'),
               ('pageBreakBefore', '0'), ('lineWrap', 'BREAK'))
UNKNOWN_BYTES = ('x:opaque="&#65;"', "<x:future flag='&#65;'>opaque</x:future>")


def style(pid, horizontal='LEFT', spacing='160', omit=(), **overrides):
    """A paraPr with all six native breakSetting attributes plus opaque bytes."""
    values = dict(BREAK_ORDER)
    values.update(overrides)
    attrs = ''.join(' %s="%s"' % (k, v) for k, v in values.items() if k not in omit)
    return ('<hh:paraPr id="%s" x:opaque="&#65;">'
            '<hh:breakSetting%s/>'
            '<hh:align horizontal="%s" vertical="BASELINE"/>'
            '<hh:lineSpacing type="PERCENT" value="%s" unit="HWPUNIT"/>'
            "<x:future flag='&#65;'>opaque</x:future></hh:paraPr>") % (pid, attrs, horizontal, spacing)


def plain_style(pid, horizontal='LEFT'):
    """A paraPr without hh:breakSetting at all (fail-closed source)."""
    return ('<hh:paraPr id="%s" x:opaque="&#65;">'
            '<hh:align horizontal="%s" vertical="BASELINE"/>'
            '<hh:lineSpacing type="PERCENT" value="160" unit="HWPUNIT"/>'
            "<x:future flag='&#65;'>opaque</x:future></hh:paraPr>") % (pid, horizontal)


def header(styles, item_count=None):
    count = len(styles) if item_count is None else item_count
    return ('<hh:head xmlns:hh="%s" xmlns:x="urn:oracle:opaque"><hh:refList>'
            '<hh:paraProperties itemCnt="%s">' % (HH, count)
            + ''.join(styles) + '</hh:paraProperties></hh:refList></hh:head>').encode()


def document(styles, item_count=None):
    payload = entries()
    payload[HEADER] = header(styles, item_count)
    return payload


def with_appended_style(payload, style_xml, old_count):
    head = payload[HEADER].decode().replace('itemCnt="%d"' % old_count, 'itemCnt="%d"' % (old_count + 1))
    if style_xml:
        head = head.replace('</hh:paraProperties>', style_xml + '</hh:paraProperties>')
    return head.encode()


def drop_cache(para):
    """Remove only the paragraph's own trailing hp:linesegarray, not nested cell caches."""
    tail = CACHE + '</hp:p>'
    return para[:-len(tail)] + '</hp:p>' if para.endswith(tail) else para


def section(payload, first=1, refs=None, keep=()):
    """Drop hp:linesegarray from the anchor paragraph to section end and repoint refs."""
    xml = payload[SECTION].decode()
    for index in range(first, len(PARAS)):
        if index in keep:
            continue
        para = PARAS[index]
        xml = xml.replace(para, drop_cache(para))
    for index, ref in sorted((refs or {}).items()):
        para = drop_cache(PARAS[index])
        xml = xml.replace(para, para.replace('paraPrIDRef="0"', 'paraPrIDRef="%s"' % ref))
    return xml.encode()


def fmt(path, **flags):
    return request('paragraph.format', path=path, **flags)


class PaginationFormatTests(unittest.TestCase):
    def assert_pass(self, o, c, r):
        result = check(o, c, r)
        self.assertEqual(result['status'], 'pass', result)
        self.assertTrue(result['ok'])
        return result

    def assert_reject(self, o, c, r, code=None, status=None):
        result = check(o, c, r)
        self.assertFalse(result['ok'], result)
        if code:
            self.assertEqual(result['diagnostics'][0]['code'], code, result)
        if status:
            self.assertEqual(result['status'], status, result)
        return result

    # ----- positive: true / false / multiflag / clone / reuse / noop -----

    def test_keep_with_next_true_clones_and_repoints(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        report = self.assert_pass(archive(original), archive(candidate), fmt([1], keepWithNext=True))
        self.assertEqual(report['addedStyles'], ['2'])
        self.assertEqual(report['cacheRemovals'], 4)
        self.assertEqual(len(report['changes']), 1)
        self.assertEqual(report['expectedIntents'][0]['keepWithNext'], True)

    def test_keep_with_next_false_writes_zero(self):
        # Source already holds keepWithNext="1"; the request must overwrite it with 0.
        original = document([style('0', keepWithNext='1'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='0'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        report = self.assert_pass(archive(original), archive(candidate), fmt([1], keepWithNext=False))
        self.assertEqual(report['expectedIntents'][0]['keepWithNext'], False)
        self.assertIn(b'keepWithNext="0"', candidate[HEADER])

    def test_multiflag_true_sets_every_requested_attribute(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        clone = style('2', keepWithNext='1', keepLines='1', widowOrphan='1', pageBreakBefore='1')
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, clone, 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        report = self.assert_pass(archive(original), archive(candidate), fmt(
            [1], keepWithNext=True, keepLines=True, widowOrphan=True, pageBreakBefore=True))
        intent = report['expectedIntents'][0]
        for name in BREAK_FLAGS:
            self.assertIs(intent[name], True)

    def test_multiflag_mixed_true_false(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        clone = style('2', keepWithNext='1', keepLines='0', widowOrphan='0', pageBreakBefore='1')
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, clone, 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        report = self.assert_pass(archive(original), archive(candidate), fmt(
            [1], keepWithNext=True, keepLines=False, widowOrphan=False, pageBreakBefore=True))
        intent = report['expectedIntents'][0]
        self.assertIs(intent['keepWithNext'], True)
        self.assertIs(intent['keepLines'], False)
        self.assertIs(intent['widowOrphan'], False)
        self.assertIs(intent['pageBreakBefore'], True)

    def test_flag_with_alignment_clone(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', horizontal='CENTER', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_pass(archive(original), archive(candidate), fmt([1], alignment='center', keepWithNext=True))

    def test_batch_clones_once_then_reuses(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2', 4: '2'})
        req = {'schemaVersion': 1, 'operations': [
            {'op': 'paragraph.format', 'entry': SECTION, 'path': [1], 'keepWithNext': True},
            {'op': 'paragraph.format', 'entry': SECTION, 'path': [4], 'keepWithNext': True}]}
        report = self.assert_pass(archive(original), archive(candidate), req)
        self.assertEqual(report['addedStyles'], ['2'])
        self.assertEqual(report['cacheRemovals'], 4)
        self.assertEqual(len(report['changes']), 2)

    def test_reuse_existing_equivalent_definition(self):
        original = document([style('0'), style('1', horizontal='RIGHT'), style('2', keepWithNext='1')])
        candidate = copy.deepcopy(original)
        candidate[SECTION] = section(original, 1, {1: '2'})
        report = self.assert_pass(archive(original), archive(candidate), fmt([1], keepWithNext=True))
        self.assertEqual(report['addedStyles'], [])
        self.assertEqual(candidate[HEADER], original[HEADER])

    def test_reuse_does_not_touch_unrelated_style_bytes(self):
        original = document([style('0'), style('1', horizontal='RIGHT'), style('2', keepWithNext='1')])
        candidate = copy.deepcopy(original)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_pass(archive(original), archive(candidate), fmt([1], keepWithNext=True))
        # Only the target's paraPrIDRef moved; every definition byte is identical.
        self.assertEqual(candidate[HEADER], original[HEADER])
        self.assertEqual(candidate[SECTION].count(b'paraPrIDRef="2"'), 1)

    def test_noop_when_value_already_equal(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        report = self.assert_pass(archive(original), archive(original), fmt([1], keepWithNext=False))
        self.assertEqual(report['changes'], [])
        self.assertEqual(report['cacheRemovals'], 0)
        self.assertEqual(report['addedStyles'], [])

    def test_noop_flag_and_alignment_together(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        self.assert_pass(archive(original), archive(original), fmt([1], alignment='left', keepWithNext=False))

    def test_noop_requires_whole_zip_bytes(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate['Opaque/data.bin'] = b'touched'
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=False), 'PAYLOAD_CHANGED')

    def test_max_id_noop_does_not_allocate(self):
        original = document([style('0'), style('18446744073709551615', horizontal='RIGHT')])
        report = self.assert_pass(archive(original), archive(original), fmt([1], keepWithNext=False))
        self.assertEqual(report['changes'], [])

    def test_clone_preserves_unrequested_native_and_opaque_bytes(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_pass(archive(original), archive(candidate), fmt([1], keepWithNext=True))
        clone = candidate[HEADER].decode().split('<hh:paraPr id="2"', 1)[1]
        for token in UNKNOWN_BYTES:
            self.assertIn(token, clone)
        for attr in ('breakLatinWord="KEEP_WORD"', 'breakNonLatinWord="BREAK_WORD"',
                     'widowOrphan="0"', 'keepLines="0"', 'pageBreakBefore="0"', 'lineWrap="BREAK"'):
            self.assertIn(attr, clone)

    def test_allocated_id_is_not_predetermined(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('42', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '42'})
        self.assert_pass(archive(original), archive(candidate), fmt([1], keepWithNext=True))

    def test_malformed_requested_value_is_overwritten(self):
        # keepWithNext="yes" is not a recognized boolean; the request explicitly
        # sets false, so the clone must carry the canonical 0.
        original = document([style('0', keepWithNext='yes'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='0'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_pass(archive(original), archive(candidate), fmt([1], keepWithNext=False))
        self.assertNotIn(b'keepWithNext="yes"', candidate[HEADER].split(b'<hh:paraPr id="2"', 1)[1])

    # ----- strict request validation -----

    def test_non_boolean_flags_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        for value in (1, 0, 'true', 'false', 1.0, [], {}, '1'):
            with self.subTest(value=value):
                self.assert_reject(archive(original), archive(original),
                                   fmt([1], keepWithNext=value), 'INVALID_REQUEST', 'error')

    def test_each_flag_requires_json_boolean(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        for name in BREAK_FLAGS:
            with self.subTest(name=name):
                self.assert_reject(archive(original), archive(original),
                                   fmt([1], **{name: 'yes'}), 'INVALID_REQUEST', 'error')

    def test_all_none_without_alignment_or_spacing_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        self.assert_reject(archive(original), archive(original), fmt([1], keepWithNext=None),
                           'INVALID_REQUEST', 'error')
        self.assert_reject(archive(original), archive(original), request('paragraph.format', path=[1]),
                           'INVALID_REQUEST', 'error')

    def test_unknown_flag_field_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        self.assert_reject(archive(original), archive(original), fmt([1], keepTogether=True),
                           'INVALID_REQUEST', 'error')

    # ----- fail-closed native structure -----

    def test_missing_break_setting_element_unsupported(self):
        original = document([plain_style('0'), plain_style('1', horizontal='RIGHT')])
        self.assert_reject(archive(original), archive(original), fmt([1], keepWithNext=True),
                           'UNSUPPORTED', 'unsupported')

    def test_missing_requested_attribute_unsupported(self):
        original = document([style('0', omit=('keepWithNext',)), style('1', horizontal='RIGHT')])
        self.assert_reject(archive(original), archive(original), fmt([1], keepWithNext=True),
                           'UNSUPPORTED', 'unsupported')
        # A different, present attribute still works against the same source.
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', omit=('keepWithNext',), keepLines='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_pass(archive(original), archive(candidate), fmt([1], keepLines=True))

    def test_bad_original_style_count_unsupported(self):
        original = document([style('0'), style('1', horizontal='RIGHT')], item_count=5)
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 5)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'UNSUPPORTED', 'unsupported')

    # ----- clone/reuse accounting rejected when wrong -----

    def test_reuse_required_but_new_style_allocated(self):
        original = document([style('0'), style('1', horizontal='RIGHT'), style('2', keepWithNext='1')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('5', keepWithNext='1'), 3)
        candidate[SECTION] = section(original, 1, {1: '5'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'FORMAT_MISMATCH', 'fail')

    def test_fresh_id_collision_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[SECTION] = section(original, 1, {1: '1'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'FORMAT_MISMATCH', 'fail')

    def test_noop_must_not_allocate(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='0'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=False),
                           'ATTRIBUTE_CHANGED', 'fail')

    def test_item_count_not_bumped_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        # Three definitions but itemCnt left at 2.
        candidate[HEADER] = header([style('0'), style('1', horizontal='RIGHT'),
                                    style('2', keepWithNext='1')], item_count=2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'ATTRIBUTE_CHANGED', 'fail')

    def test_extra_definition_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(
            original, style('2', keepWithNext='1') + style('3', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'STRUCTURE_CHANGED', 'fail')

    # ----- candidate outside-target mutations rejected -----

    def test_shared_source_style_mutation_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[HEADER] = candidate[HEADER].replace(b'vertical="BASELINE"', b'vertical="TOP"', 1)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'ATTRIBUTE_CHANGED', 'fail')

    def test_unrequested_definition_deleted_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = header([style('0'), style('2', keepWithNext='1')], 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'ATTRIBUTE_CHANGED', 'fail')

    def test_unrequested_break_attribute_mutation_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1', widowOrphan='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'ATTRIBUTE_CHANGED', 'fail')

    def test_unrequested_opaque_attribute_mutation_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        clone = style('2', keepWithNext='1').replace('x:opaque="&#65;"', 'x:opaque="B"')
        candidate[HEADER] = with_appended_style(original, clone, 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'ATTRIBUTE_CHANGED', 'fail')

    def test_unrequested_opaque_lexical_mutation_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        clone = style('2', keepWithNext='1').replace("flag='&#65;'", "flag='A'")
        candidate[HEADER] = with_appended_style(original, clone, 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'LEXICAL_CHANGED', 'fail')

    def test_requested_true_written_as_word_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='true'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'ATTRIBUTE_CHANGED', 'fail')

    def test_requested_false_written_as_word_rejected(self):
        original = document([style('0', keepWithNext='1'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='false'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=False),
                           'ATTRIBUTE_CHANGED', 'fail')

    def test_non_target_paragraph_mutation_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'}).replace(b'KEEP', b'CORRUPT')
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'TEXT_CHANGED', 'fail')

    def test_cache_retained_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'}, keep=(2,))
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'STRUCTURE_CHANGED', 'fail')

    def test_other_section_mutation_rejected(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        candidate['Contents/section1.xml'] = candidate['Contents/section1.xml'].replace(b'OTHER', b'WRONG')
        self.assert_reject(archive(original), archive(candidate), fmt([1], keepWithNext=True),
                           'TEXT_CHANGED', 'fail')

    def test_spoofed_intent_cannot_authorize_corruption(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        req = fmt([1], keepWithNext=True)
        req['intents'] = [{'op': 'paragraph.format', 'entry': SECTION, 'path': [1],
                           'alignment': None, 'lineSpacingPercent': None, 'keepWithNext': False,
                           'keepLines': None, 'widowOrphan': None, 'pageBreakBefore': None}]
        self.assert_reject(archive(original), archive(candidate), req, 'INTENT_MISMATCH', 'fail')

    def test_explicit_expected_intent_accepted(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        req = fmt([1], keepWithNext=True)
        req['intents'] = [{'op': 'paragraph.format', 'entry': SECTION, 'path': [1],
                           'alignment': None, 'lineSpacingPercent': None, 'keepWithNext': True,
                           'keepLines': None, 'widowOrphan': None, 'pageBreakBefore': None}]
        self.assert_pass(archive(original), archive(candidate), req)

    def test_intent_derivation_matches_across_operations(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', horizontal='CENTER', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        report = self.assert_pass(archive(original), archive(candidate),
                                  fmt([1], alignment='center', keepWithNext=True))
        self.assertEqual(report['expectedIntents'], [{
            'op': 'paragraph.format', 'entry': SECTION, 'path': [1],
            'alignment': 'center', 'lineSpacingPercent': None, 'keepWithNext': True,
            'keepLines': None, 'widowOrphan': None, 'pageBreakBefore': None}])


class PaginationOracleGuardTests(unittest.TestCase):
    """The oracle must remain a preservation checker, not an echo of the request."""

    def test_original_only_must_not_pass(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        result = check(archive(original), archive(original), fmt([1], keepWithNext=True))
        self.assertFalse(result['ok'], result)

    def test_candidate_is_parsed_not_trusted(self):
        original = document([style('0'), style('1', horizontal='RIGHT')])
        candidate = copy.deepcopy(original)
        candidate[HEADER] = with_appended_style(original, style('2', keepWithNext='1'), 2)
        candidate[SECTION] = section(original, 1, {1: '2'})
        data = archive(candidate)
        package = Package(data)
        ref = package.xml[SECTION].root.at([1]).attrs['paraPrIDRef']
        self.assertEqual(ref, '2')
        self.assertEqual(len([n for n in package.xml[HEADER].root.walk()
                              if n.tag == HH + '}paraPr']), 3)


if __name__ == '__main__':
    unittest.main()
