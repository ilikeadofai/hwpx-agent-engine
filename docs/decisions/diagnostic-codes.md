# 진단 코드 목록 (구현 계획 1-5)

작성: 2026-10-16, 총괄. 설계서의 코드와 hae-diag `Code` enum은 이 표와 1:1이어야 한다. "추가"는 설계서에 이름이 없지만 구현에 필요해 총괄이 정한 코드다. 설계서를 개정할 때 이 표도 같이 고친다.

| 코드 | 설계서 | 단계 | 뜻 |
|---|---|---|---|
| PACKAGE_REJECTED | §11 | 1 | 열기 단계 패키지 거절. reason에 사유 |
| RESOURCE_LIMIT | §8·§11 | 1 | 한도 초과(크기·항목 수·해제량·깊이·화소·메모리·이력). document.validate는 방문한 XML 요소가 `max_validate_elements`(기본 1,000,000)를 넘으면 reason:validate_scan_limit으로 거절하고 부분 결과를 돌려주지 않음 document.exportText는 결과가 Limits.max_text_export_bytes(기본 16 MiB)를 넘으면 reason:text_export_too_large와 detail.{limit,limitBytes,producedBytes}로 거절 text.replaceAll은 바꿀 수 있는 일치가 maxMatches를 넘으면 commit 전에 이 코드로 거절하고 detail.maxMatches를 담음 hwp5.inspect는 해제 누적이 max_inflate_total, 컨테이너 항목이 max_entries, 문단 수가 max_hwp5_paragraphs(기본 1,000,000)를 넘으면 거절 |
| STATE_INVARIANT_ERROR | §4 | 1 | commit 전 정규 상태와 파생물 불일치 |
| PROJECT_INTEGRITY_ERROR | §5 | 1 | .hwpwork 무결성 검사 실패 |
| PROJECT_LOCKED | §5·§11 | 1 | 프로젝트 잠금 실패 |
| EXTERNAL_MODIFICATION | §11 | 1 | 디스크 파일이 마지막 저장 hash와 다름 |
| SAVE_DURABILITY_UNCERTAIN | §11 | 1 | 공개 뒤 부모 디렉터리 fsync 실패 |
| VERSION_CONFLICT | §6 | 1 | expectedVersion 불일치 |
| HISTORY_EMPTY | §6·§8 | 1 | 되돌리거나 다시 적용할 이력 없음 |
| SNAPSHOT_UNAVAILABLE | §8 | 1 | 해제했거나 없는 스냅샷 |
| SESSION_MISMATCH | §6 | 1 | 다른 sessionId |
| SESSION_REQUIRED | §6 | 1 | 일회성 호출 사이 Undo/Redo |
| UNKNOWN_WRITER | §6 | 1 | 발급하지 않았거나 다른 연결의 writerId |
| REQUEST_ID_CONFLICT | §6 | 1 | 같은 번호·다른 내용 |
| REPLAY_TOO_OLD | §6 | 1 | 이미 지난 번호 |
| REQUEST_OUT_OF_ORDER | §6 | 1 | 건너뛴 번호 |
| TARGET_NOT_FOUND | §6 | 1 | 대상 없음 |
| AMBIGUOUS_TARGET | §6 | 1 | 대상 모호 |
| UNSUPPORTED | §6 | 1 | 지원하지 않는 변경·문서 조건. reason에 사유 |
| INVALID_RANGE | §6·0.2 §2 | 1 | 범위가 문단 밖·역순이거나 빈 문자열 삽입, 삽입 위치가 textSpans 밖 |
| INVALID_ARGUMENT | 0.2 §4 | 1 | text/paragraphs 누락·동시 입력 또는 문단 배열 길이 불일치. detail.paragraphCount는 실제 문단 수. document.exportText는 path 확장자가 format과 맞지 않으면 reason:extension_mismatch |
| RANGE_CROSSES_CONTROL | §6 | 1 | 범위가 탭·줄바꿈·필드·개체 경계를 지남 |
| UNSUPPORTED_CONTENT_IN_RANGE | §6 | 1 | 범위 안 텍스트 외 자식·해석 불가 속성 |
| CONTROLS_PRESERVED | 0.2 §3 | 1 | (경고) 범위 내 개체·탭·줄바꿈 유지. detail.count는 유지 수, detail.offsets는 그 개체들의 변경 후 문단 grapheme 오프셋 배열(원래 순서) |
| TAB_GEOMETRY_COPIED | 추가 | 1 | (경고) 다른 문단(같은 tabPrIDRef)의 native hp:tab width/leader/type를 복사해 새 탭을 만들었으며 width는 재계산하지 않음. detail.source=same_tab_pr, tabCount, copiedCount, tabs[{tabOrdinal, targetTabPrIDRef, sourceTabPrIDRef, sourceParagraphElement, selectedCodepoint, width/leader/type, widthComputed=false}], widthComputed=false. 각 삽입 탭은 실제 삽입 위치에서 문맥 donor를 선택하며, beforeText는 마지막 covered control 뒤 실제 위치를 쓴다 |
| FORMAT_COLLAPSED | §6 | 1 | (경고) 여러 글자 모양이 하나로 합쳐짐. 범위가 모양이 다른 공백으로 시작하면 `detail.leadingBlankShape`·`detail.visibleStart` |
| MATCHES_SKIPPED | 0.2 §7-2 | 1 | (경고) text.replaceAll이 건너뛴 일치가 있음. detail.count는 총 건너뛴 수, detail.reasons[]는 사유별 {reason, count, locations[{nodeId, range}] 최대 50, locationsTruncated}. 사유: crosses_control(개체·탭·줄바꿈·필드 표식을 가로지름), grapheme_boundary(자소 경계가 맞지 않음), unsupported_markup(CDATA·주석·PI·리터럴 제어문자·해석 불가 속성 등), paragraph_not_editable(잠긴 문단 또는 불투명 요소가 가리키는 문단). range는 명령 전 문단의 grapheme 반열린 구간이며 경계가 맞지 않으면 바깥쪽으로 올린 구간 |
| FONT_ALREADY_SET | 추가 | 1 | (안내, severity=info) text.format의 props.font 요청이 아무것도 바꾸지 않음. detail.range, detail.fontLanguages(그 글꼴이 있는 언어), detail.fontLanguagesUnchanged(없는 언어) |
| FORM_FILL_SKIPPED | 추가 | 1 | (경고) form.fill이 strict:false에서 채우지 못한 라벨이 있음. detail.count와 detail.skipped[]({label, reason, detail?}) 참고 |
| EQUATION_FONT_PREFIX_AMBIGUOUS | 추가 | 1 | (경고) HWP 수식 스크립트의 정확한 대소문자 `rm`·`RM`·`it`·`IT`·`bold`·`BOLD`가 ASCII 영숫자에 바로 붙어 있어 고정된 rhwp 0.8.7 HWP 수식 렉서가 글꼴 명령으로 소비함. 토큰 시작은 이전 글자가 아니라 네이티브 상위 토큰 경계로 판정한다: 숫자 토큰 뒤의 `1RMS`는 `RM`+`S`로 경고하지만, 한 명령 실행 안의 숫자인 `x1RMS`·`1e3RMS`는 경고하지 않는다. `equation.insert`·`equation.setScript`·`equation.measure`가 같은 판정을 내며 스크립트를 바꾸거나 거절하지 않음. detail: command, offset(코드포인트), utf8Offset, next, occurrenceCount, occurrences[≤8]{command, offset, end, utf8Offset, utf8End, next, remainder(≤24자), remainderTruncated}, occurrencesTruncated, scriptCodePoints, scannedCodePoints(≤65536), scanTruncated |
| OBJECT_WIDER_THAN_CELL | 추가 | 1 | (경고) 표 셀에 넣은 그림·수식의 `width`가 셀 안쪽 너비보다 큼. 개체도 셀도 크기를 바꾸지 않고 그대로 넣음. detail: width, availableWidth(셀 너비 − 좌우 여백), cellWidth, marginLeft, marginRight, marginSource(`cell`=셀 자체 여백 hasMargin=1, `table`=표의 inMargin). 문단 여백은 계산에 넣지 않음 |
| RENDERER_UNAVAILABLE | §9 | 3 | 렌더러 없음·격리 미검증. 단계 1·2는 항상 이 코드 |
| PREVIEW_PAGE_LIMIT | §10 | 3 | (경고) 100쪽 초과로 partial |
| INVALID_REQUEST | 추가 | 1 | 요청 형식 오류·정의되지 않은 속성 |
| UNKNOWN_COMMAND | 추가 | 1 | 레지스트리에 없는 명령 |
| PATH_NOT_ALLOWED | 추가 | 1 | 입출력 루트 밖, 링크, 원본·이미지 덮어쓰기 시도. detail.inputRoot·detail.outputRoot에 설정된 두 폴더 |
| TARGET_EXISTS | 추가 | 1 | 내보내기·첫 저장 대상이 이미 있음 |
| VERIFY_FAILED | 추가 | 1 | 저장 관문(hae-verify) 불통과. 파일을 공개하지 않음 |
| IO_ERROR | 추가 | 1 | 그 밖의 파일 입출력 실패 |

응답 필드(코드가 아님): unalignedMatches, historyEvicted, controlChanged, replay, outcome, savedVersion.

PACKAGE_REJECTED의 reason 값: encrypted, duplicate_name, case_collision, path_escape, zip64_required, bad_mimetype, broken_manifest, dtd_or_entity, non_utf8, malformed_zip, unsupported_compression, multi_disk, crc_mismatch, size_mismatch, header_mismatch, overlapping_entries, malformed_xml, foreign_namespace, malformed_compound_file, missing_component, malformed_record_stream, distribution_unsupported. 앞의 9개는 설계서 §11, 나머지는 총괄 추가다.

HWP5(`hwp5.inspect`)의 reason은 `malformed_compound_file`(MS-CFB 헤더·FAT·디렉터리·미니 스트림 손상), `missing_component`(FileHeader/BodyText 같은 필수 요소 없음), `malformed_record_stream`(압축 해제 실패·레코드 경계 손상), `distribution_unsupported`(배포용 문서: ViewText+AES라 읽지 않음), `encrypted`(비밀번호·DRM 문서)다. 근거와 미확인 범위는 `docs/decisions/hwp5-format-notes.md`에 있다.

## 렌더러 진단(목록 밖 문자열 코드)

2026-10-17 결정. 렌더러·레이아웃 진단은 preview 결과의 `metadata.diagnostics` 안에 들어가는 문자열 코드이며 엔진 오류 코드(`hae-diag::Code`)가 아니다. 위 엔진 코드 표와 enum의 1:1 계약에 포함하지 않는다. 프리뷰의 렌더러 오류·쪽수 제한 엔진 코드는 기존 `RENDERER_UNAVAILABLE` / `PREVIEW_PAGE_LIMIT`를 유지한다(요청·자원·입출력에 대한 공통 엔진 오류도 기존 계약을 따른다).

아래 목록은 `crates/hae-render-rhwp`와 `crates/hae-exec/src/preview.rs`의 실제 생성·전달 경로를 기준으로 한다.

| 문자열 코드 | 뜻 |
|---|---|
| `LAYOUT_*` | rhwp stderr의 대문자·밑줄 코드인 배치 경고를 그대로 전달하며, `page=N`은 0부터 세는 값을 1부터 세는 쪽 번호로 바꾼다. 고정 enum 목록이 아니다. |
| `LAYOUT_OVERFLOW` | rhwp가 보고한 쪽 배치 넘침(전달 파서 시험에 포함). |
| `LAYOUT_OVERFLOW_DRAW` | rhwp가 보고한 그리기 배치 넘침(전달 파서 시험에 포함). |
| `LAYOUT_OVERFLOW_CELL_LINES` | rhwp 매니페스트의 표 셀 줄 넘침 보고. |
| `SVG_UNSAFE` | 정적 SVG 안전 검사에 실패해 해당 쪽 출력을 보류함. |
| `FONT_UNAVAILABLE` | 참조 글꼴이 작업자에 제공된 글꼴 스냅샷에 없어 대체 글꼴을 사용함. |
| `PAGE_NOT_RENDERED` | 요청한 쪽이 렌더링된 범위 밖에 있음. |
| `PNG_FAILED` | 격리 래스터 작업자가 해당 쪽 PNG를 만들지 못함(SVG는 유지 가능). |
| `PAGE_CONTENT_OMITTED` | 직렬화 응답 한도 때문에 쪽 본문을 응답에서 생략함. |
| `PAGE_CONTENT_ARTIFACT` | 쪽 본문을 설정된 출력 루트 아래 파일로 전달함. |
| `RENDERER_UNTRUSTED_CONTENT` | rhwp 매니페스트가 문서 내용을 신뢰할 수 없다고 표시함. |
| `RENDERER_STDERR` | 배치 코드로 해석되지 않은 비어 있지 않은 stderr 줄의 개수를 알림. |
| `SANDBOX_UNVERIFIED` | (경고) 렌더러가 검증된 격리 없이 실행됨(`HAE_ALLOW_UNSANDBOXED_PREVIEW` opt-in, Windows). 결과 metadata의 `sandbox.verified:false`·`enforcement[]`와 함께 읽는다. |
| `PNG_UNAVAILABLE` | (경고) PNG 래스터 작업이 이 플랫폼에서 제공되지 않아 SVG만 반환함(결과 `status`는 `partial`). |
| `NOTES_TRUNCATED` | 진단 수 한도로 추가 진단을 생략함. |
| `LAYOUT_ESTIMATED` | (정보) `document.layoutMap`의 쪽은 렌더러 추정치이며 한컴과 대조하지 않았고, 인쇄 쪽 번호·목차 라벨을 제공하지 않음. |
| `LAYOUT_SECTION_UNAVAILABLE` | (경고) 일부 구역의 쪽 정보를 만들지 못함. `sections[].reason`과 `unmappedGroups`를 함께 읽음. |
| `LAYOUT_FONTS_UNVERIFIED` | (경고) 글꼴 집합을 읽지 못해 `layoutId`가 글꼴을 포함하지 못함. |
| `LAYOUT_PAGE_NUMBER_RESTART` | (정보) `rhwpPageNumber`가 1-based 물리 쪽 번호와 다름. 인쇄 쪽 번호로 사용하지 말 것. |
| `LAYOUT_RENDER_FLAG_IGNORED` | (경고) 이 렌더러 바이너리가 해당 문단 플래그를 무시한 사례가 있음. |
| `LAYOUT_RENDER_FLAG_UNVERIFIED` | (경고) 이 렌더러 바이너리의 플래그 적용 여부를 측정하지 못함. |
| `LAYOUT_LINE_COUNT_UNVERIFIED` | (정보) 표·그림·도형 호스트 문단은 쪽으로만 매핑하고 줄 수는 독립 검증하지 않음. |

## 0.4 렌더러 탐색과 플랫폼 게이트 (2026-10-19)

새 엔진 코드(`hae-diag::Code`)는 추가하지 않는다. 기존 `RENDERER_UNAVAILABLE`의 reason 집합
(`renderer_not_configured`, `renderer_missing`, `sandbox_unverified`, `raster_worker_missing`,
`raster_worker_not_configured`, `spawn_failed`, `timeout`, `cancelled`, `output_limit`,
`render_failed`, `invalid_output`, `memory_limit`)에 `font_dir_unusable`(글꼴 폴더가 글꼴 한도를
넘거나 읽을 수 없음: 폴더 경로·출처·한도·해결 방법을 메시지에 담는다)이 더해졌다. 바뀐 것은 다음뿐이다.

- **탐색**: `HAE_RHWP`가 있으면 항상 그 값을 쓴다. 없으면 실행 파일 옆 → `../bin` → 개발 트리
  `spikes/vendor/rhwp-src/target/{release,debug}` → `PATH` 순서로 찾는다(`HAE_BWRAP`는
  `/usr/bin/bwrap` 등 기본값 뒤 `PATH`, `HAE_FONT_DIR`는 앱·사용자 글꼴 폴더 다음 한도 안에 드는 시스템 글꼴 폴더(없으면 보고되는 하위 폴더 일부),
  `HAE_RASTER`는 실행 파일 옆과 `../bin`). 탐색을 끄려면 `HAE_RENDERER_DISCOVERY=0`.
- **reason별 해결 안내**: `renderer_not_configured`·`renderer_missing`·`sandbox_unverified`·
  `raster_worker_missing`·`raster_worker_not_configured` 메시지에 "무엇을 하면 되는지" 한 줄이
  들어간다. `renderer_not_configured`의 `detail`에는 `{tool, searched[]}`(살펴본 후보 경로와
  규칙·판정)가 실린다.
- **새 reason 없음**: Windows에서 opt-in이 없을 때의 거절은 기존 `sandbox_unverified`를 그대로
  쓴다. opt-in 실행의 경고는 위 표의 문자열 코드 `SANDBOX_UNVERIFIED`다.
- **플랫폼 보장**: [renderer-isolation-platforms.md](renderer-isolation-platforms.md)의 표를 따른다.
  Linux 계약은 바뀌지 않았고, `HAE_ALLOW_UNSANDBOXED_PREVIEW`는 Windows에서만 존중된다.

## 2026-10-17 편집 가능성·범위 재시도 계약

`RANGE_CROSSES_CONTROL`의 `Diagnostic.detail`은 `textSpans: [{start,end}]`와
`textSpansTruncated: bool`을 포함한다. 문단 조회와 같은 extended grapheme cluster의
반열린 오프셋이며 앞의 최대 64개 구간을 제공한다. batch 오류에서는 `failedStep`을
병합해 두 정보를 함께 보존한다. 구간은 실패 단계 직전 후보 상태를 설명하므로,
batch 롤백 뒤 현재 문서에서 재조회한다. 코드는 추가하지 않는다.

개요의 `edits.<command>.reason`과 `notEditableReason`은 진단 코드가 아닌 지원 사유다.
문단 text.replace의 `no_text_span`, `no_run`, 공통
`document_readonly`·노드 잠금 사유, paragraph.format의 `no_header`·`no_paraPr`·`paraPr_shape`,
셀의 `nested_table`·`no_run`·`range_crosses_control`·
`unsupported_content_in_range` 등이 포함된다. 셀 전체 교체 거절은 자손 문단의 교체 거절을
뜻하지 않으며 `childParagraphsEditable`과 자손 문단의 `edits`를 확인한다.


0.2 §7-1: preserve 범위 안 필드 시작/끝(하이퍼링크 포함)은 RANGE_CROSSES_CONTROL(reason:field_boundary_in_range)로 거절한다. 개체 전용 문단의 유효한 경계 위치는 길이 0 textSpans로 광고한다.
0.3 `text.format`은 새 코드를 만들지 않는다. 길이 0·역전·문단 밖 범위는 INVALID_RANGE, CDATA·주석·PI 교차와 해석 불가 속성은 UNSUPPORTED_CONTENT_IN_RANGE, 필드 경계는 field_boundary_in_range, 외부 namespace 요소를 품은 문단은 contains_opaque(UNSUPPORTED)로 0.2와 같은 코드를 쓴다. `range`를 생략했는데 문단에 글자가 없으면 INVALID_RANGE(reason:empty_paragraph)다. 명시한 `range`에 새 글자 모양이 둘 이상 필요하면 UNSUPPORTED(reason:multiple_charPr_required), 범위에 글자로 저장된 탭·줄바꿈이 있으면 `controls`와 무관하게 UNSUPPORTED_CONTENT_IN_RANGE(reason:raw_control_character)다.

`element.query`의 쪽 나눔도 새 코드를 만들지 않는다. `limit`가 1..=500 밖이거나 커서 형식이 틀리면 INVALID_REQUEST, 다른 revision의 커서는 VERSION_CONFLICT, 글자를 뺀 일치 하나도 응답 한도에 안 들어가면 RESOURCE_LIMIT다. 잘린 글자는 오류가 아니라 `textTruncated`로 알린다.

`text.format`의 `props.font` 거절은 새 최상위 코드를 만들지 않고 `UNSUPPORTED`의 reason으로 구분한다. `font_not_in_document`는 어느 언어 목록에도 없는 이름(`detail.availableFonts` 최대 50개·4096바이트, `availableFontCount`, `availableFontsTruncated`. `font_ambiguous`로 거절될 이름은 빼고 `ambiguousFonts`·`ambiguousFontCount`·`ambiguousFontsTruncated`에 같은 한도로 따로 담는다), `font_ambiguous`는 한 언어에 같은 이름이 둘 이상이고 글자 모양이 가장 많이 쓰는 정의가 하나로 정해지지 않는 경우(`detail.language`, `detail.fontIds`, `detail.useCounts`), `font_shape`는 `fontfaces`가 하나가 아니거나 언어·글꼴 ID가 중복·비수치인 경우다. 글자 모양의 `fontRef` 누락·중복·언어 속성 누락과 내용이 든 `supscript`/`subscript`는 기존 `charPr_shape`다. 빈 `font`는 `INVALID_REQUEST`다.

0.2 §7-2: text.replaceAll은 건너뛴 일치를 MATCHES_SKIPPED(경고)로, 여러 글자 모양이 합쳐진 일치를 하나의 FORMAT_COLLAPSED(경고, detail.matches)로 알린다. 빈 find·탭/줄바꿈이 든 text는 INVALID_REQUEST, maxMatches가 1..10000 밖이면 INVALID_ARGUMENT, 없는 scope는 TARGET_NOT_FOUND다.

### 수식 편집 reason (0.3)

새 최상위 진단 코드는 추가하지 않습니다. `INVALID_REQUEST`는 빈 script/props, XML 금지 문자, 잘못된 속성 값/limit/cursor에 사용합니다. `UNSUPPORTED`의 `equation_script_notation`은 새 script의 확인되지 않은 역슬래시/큰따옴표/제어·markup 표기 또는 맞지 않는 중괄호, `equation_script_shape`는 원본 script의 누락/중복, `equation_script_markup`은 원본 script의 CDATA·주석·PI·자식 요소·속성을 뜻합니다. stale cursor는 `VERSION_CONFLICT`, 변조 후보는 `VERIFY_FAILED`입니다.

## 0.4 문서 검사(`document.validate`) 결과 코드

`hae-diag::Code` enum은 늘리지 않습니다. 이 명령의 `items[].code`·`items[].severity`·`items[].reason`은 **결과 필드**다(렌더러 진단과 같은 성격). 엔진 오류는 기존 코드를 씁니다: 인자 오류(빈/범위 밖 `limit`·`maxExamples`, 잘못된 cursor)는 `INVALID_REQUEST`, 다른 revision·selector의 커서는 `VERSION_CONFLICT`, 없는 `scope` nodeId는 `TARGET_NOT_FOUND`, XML 요소 방문이 `Limits::max_validate_elements`를 넘으면 `RESOURCE_LIMIT`(`reason: validate_scan_limit`, `detail.{limit,limitElements,visitedElements}`; 부분 결과를 돌려주지 않고 거절).

설계·근거(코퍼스 실측과 심각도 결정): [document-validate-2026-10-19.md](document-validate-2026-10-19.md).

| 결과 코드 | severity | reason | 조건 |
|---|---|---|---|
| `unknown_element` | warning | `element_not_in_owpml_model` | 사전이 모르는 요소 이름(사전이 채워진 namespace 안) |
| `unknown_attribute` | info | `attribute_not_in_owpml_model` | 모델이 그 요소 이름에서 읽지 않는 속성 |
| `unknown_namespace` | info | `namespace_not_in_owpml_model` | 모델이 다루지 않는 namespace, 또는 모델이 선언만 하고 이름을 두지 않은 namespace |
| `missing_package_item` | error | `mimetype_absent`·`mimetype_not_first`·`mimetype_value_mismatch`·`container_absent`·`rootfile_absent`·`section_absent`·`section_entry_absent`·`header_entry_absent` | 현재 패키지에 필수 항목이 없음 |
| `missing_package_item` | warning | `header_absent` | header 파트가 아예 없음. 참조·자원 검사를 하지 않고 `checked.referenceIntegrity:false`로 알림 |
| `unresolved_reference` | warning | `reference_not_in_header` | `charPrIDRef`·`paraPrIDRef`·`styleIDRef`·`nextStyleIDRef`·`borderFillIDRef` 값이 header 정의에 없음(값별 1행) |
| `unset_reference` | info | `reference_unset_sentinel` | 참조 값이 `4294967295`(`(UINT)-1`). dangling으로 세지 않음 |
| `count_mismatch` | error | `item_cnt_mismatch`·`font_cnt_mismatch`·`sec_cnt_mismatch` | 선언 카운트와 실제 자식 수 또는 구역 수 불일치 |
| `duplicate_resource_id` | error | `duplicate_id_in_header` | 같은 종류의 자원 id가 header에 두 번 이상 정의됨 |
| `unused_resource` | info | `no_reference_in_document` | 정의됐지만 아무 속성도 참조하지 않는 `charPr`·`paraPr`·`style`·`borderFill`(종류별 1행) |

`severity` 값은 `error`/`warning`/`info` 셋이다. `summary.byCode[]`가 코드별 행 수(`findings`)와 발생 수(`issues`)를 담고, `checked`가 실제 비교 범위(`xmlEntries`·`elements`·`attributes`·`references`·`namespaces`·`packageItems`·`dictionary`)를 담는다. 항목별로 다른 reason 문자열을 만들지 않는다 — 위 표가 전부다.

### 0.3 좁은 편집 명령 사유 (기존 코드 사용)

새 진단 코드는 추가하지 않는다. `paragraph.setStyle`의 없는 스타일과 `header.setText`의 없는 구역/머리말/꼬리말/문단은 `TARGET_NOT_FOUND`다. `UNSUPPORTED`의 `style_shape`는 기존 참조 속성 누락·중복 스타일 ID, `image_geometry`는 누락·중복·비정상 기하/행렬 또는 정수 기하 범위 초과, `header_control`은 여백·번호·필드·탭·개체 제어를 담은 머리말/꼬리말 문단을 뜻한다. `no_text_fragment`는 기존 텍스트 조각이 없어 생성 없이 교체할 수 없는 경우다. 잘못된 mode/kind·target/targets 형식은 `INVALID_REQUEST`, 변조 후보는 `VERIFY_FAILED`다.

0.3 `link.list`·`trackchange.list`도 새 코드를 만들지 않는다. 커서(`revision:offset`) 형식 오류는 INVALID_REQUEST, 다른 revision의 커서는 VERSION_CONFLICT, 없는 `scope`는 TARGET_NOT_FOUND를 쓰며 두 명령은 문서를 바꾸지 않는다. 변경 추적 문서의 `readonlyReasons: ["track_changes"]` 잠금은 그대로 유지되고 `trackchange.list`는 조회만 한다.

## 0.3 구역 설정의 reason

새 `Code` enum은 추가하지 않습니다.

| 코드 | reason | 조건 |
|---|---|---|
| `UNSUPPORTED` | `structure_change_unsupported` | 없는 구역/요소 생성이 필요함, secPr 개수·소유 문단이 지원 구조가 아님, scope가 구역 문단이 아님, 본문 영역 검사를 위한 명시 원본 값이 없거나 수치가 아님 |
| `INVALID_REQUEST` | `non_positive_body_area` | 용지·여백·제본을 반영한 본문 폭 또는 높이가 0 이하 |
| `INVALID_REQUEST` | (없음) | 빈 편집, 잘못된 enum/범위/자료형, scope와 sectionIndex 동시 지정 |
| `VERIFY_FAILED` | 기존 검증 reason | 원본과 요청에서 독립 도출한 결과와 후보가 다름. 요청 밖 속성·구역·순서·ZIP 재인코딩 포함 |

0.3 `form.fill`: strict(기본)에서 하나라도 실패하면 아무것도 바꾸지 않고 거절한다. 사유가 모두 label_not_found면 TARGET_NOT_FOUND, 모두 ambiguous_label이면 AMBIGUOUS_TARGET, 그 밖에는 UNSUPPORTED이며 세 경우 모두 `reason: "form_fill_rejected"`와 `detail.failures[]`(라벨별 `{label, reason, detail?}`)를 담는다. strict:false는 성공한 라벨만 적용하고 건너뛴 라벨을 결과 `skipped[]`와 FORM_FILL_SKIPPED(경고)로 보고한다. 라벨별 `reason` 문자열은 진단 코드가 아닌 지원 사유다: `label_not_found`(일치 셀 없음), `ambiguous_label`(일치 셀 2개 이상), `no_cell_geometry`(라벨 셀에 cellAddr 없음), `no_target_cell`(오른쪽·아래 셀 없음), `ambiguous_target`(오른쪽 또는 아래 후보가 2개 이상), `target_not_empty`(대상 셀에 이미 글자 있음), `conflicting_target`(두 라벨이 같은 셀을 가리킴), 그리고 대상 셀의 cell.setText 거절 사유(`nested_cell`·`nested_table`·`cell_paragraph_count`·`no_run`·`verify_unsupported_markup`·`unsupported_content_in_range`·`verify_no_top_level_paragraph`·잠금 사유). 빈 `values`·빈 라벨·여러 줄 라벨·빈 값·탭/줄바꿈이 든 값은 INVALID_ARGUMENT, `scope`가 표·구역이 아니면 UNSUPPORTED(`form_scope`), 없는 scope nodeId는 TARGET_NOT_FOUND다. 값 셀에 누름틀 같은 필드가 있으면 `target_not_empty` 대신 `target_holds_field`(`detail.fieldParagraphs`, `detail.hint`)다.

0.3 `field.list`·`field.setText`도 새 코드를 만들지 않는다. 조회는 scope가 문단·표·셀·구역이 아니면 INVALID_ARGUMENT, 없는 scope는 TARGET_NOT_FOUND, 커서 형식 오류는 INVALID_REQUEST, 다른 revision의 커서는 VERSION_CONFLICT다. 편집의 선택자 모호는 AMBIGUOUS_TARGET, 선택자 없음·순번 밖은 TARGET_NOT_FOUND이며, 지원하지 않는 필드 종류와 안전하지 않은 값 영역은 UNSUPPORTED_CONTENT_IN_RANGE에 reason을 담아 거절한다. reason 값: unsupported_field_type, multi_paragraph_field, nested_field, unpaired_field, field_lexical_markup, field_contains_control_or_opaque, no_text_fragment, paragraph_not_editable.

## 0.3 표 행·열 추가·삭제(`table.insertRow`·`deleteRow`·`insertColumn`·`deleteColumn`)

새 `Code` enum은 추가하지 않습니다. 설계: [table-structure-node-creation-design.md](table-structure-node-creation-design.md) §9.

| 코드 | reason | 조건 |
|---|---|---|
| `INVALID_ARGUMENT` | `index_out_of_range` | 삽입 `index`가 `0..=줄 수` 밖, 삭제 `index`가 `0..줄 수` 밖이거나 `index+count`가 줄 수를 넘음 |
| `INVALID_ARGUMENT` | `count_out_of_range` | `count`가 `1..=1024` 밖 |
| `INVALID_ARGUMENT` | `table_size_limit` | 결과 행 또는 열 수가 1024 초과 |
| `INVALID_ARGUMENT` | `would_empty_table` | 모든 행(열)을 지우려 함 |
| `UNSUPPORTED` | `merged_cell_blocks_delete` | 행 삭제: 삭제 구간에서 시작해 그 아래로 이어지는 병합 셀이 있음. 열 삭제: 구간과 겹치는 병합 셀이 있음. `detail.cells[]`({nodeId,row,col,rowSpan,colSpan}, 최대 16개)·`detail.cellCount` |
| `UNSUPPORTED` | `insert_inside_merged_cell` | 열 삽입 경계가 병합 셀을 가름(행 삽입은 병합 셀을 늘림). `detail.cells[]` 동일 형식 |
| `UNSUPPORTED` | `no_simple_template_line` | 복제할 이웃 줄이 없음. 행: 두 이웃 행 모두 자기 행에만 있는 셀이 없음. 열: 두 이웃 열 모두 가로 병합 셀이 덮음 |
| `UNSUPPORTED` | `row_height_undetermined` | 행 삭제: 지울 행에 자기 행에만 있는 셀이 없어 높이를 모름 |
| `UNSUPPORTED` | `cell_template_unsupported` | 복제할 셀에 `subList` 하나·첫 문단·첫 run·`charPrIDRef`가 없음 |
| `UNSUPPORTED` | `delete_content_unsupported` | 삭제할 셀에 글·줄바꿈·탭 외 요소(그림·수식·필드·도형·각주 등). `detail.element`에 요소 이름 |
| `UNSUPPORTED` | `row_would_become_empty` | 열 삭제 뒤 셀이 하나도 없는 행이 생김 |
| `UNSUPPORTED` | `table_cellzone_unsupported` | `hp:cellzoneList`가 있는 표 |
| `UNSUPPORTED` | `table_geometry_unsupported`·`nested_table` | 기존 치수 명령과 같은 전제(격자 완전성, `cellSpacing=0`, `ABSOLUTE` 크기, 열 폭 결정 가능, 중첩 표 없음) 위반 |
| `UNSUPPORTED` | `structure_change_unsupported` | 옛 이름(`table.addRow`·`insertRows`·`removeColumn` 등). 구역 설정 명령의 같은 reason과 별개이며 메시지가 새 명령 이름을 안내함 |
| `STATE_INVARIANT_ERROR` | — | 구조 변경 선언(`TableRemap`)과 후보 문서가 어긋남. 편집기 결함 방어선이며 commit되지 않음 |
| `VERIFY_FAILED` | 기존 검증 reason | 원본과 요청에서 독립 도출한 기대 바이트와 후보가 다름(새 셀 속성·텍스트·주소·크기·캐시·요청 밖 변경 포함) |

대상이 표가 아니면 기존대로 `UNSUPPORTED`/`wrong_kind`, 없는 nodeId는 `TARGET_NOT_FOUND`, 인자 형식 오류(음수 `index` 등)는 `INVALID_REQUEST`입니다. 응답 `structure[]`의 `created`/`removed`/`shifted`는 진단이 아니라 결과입니다.

## 셀 병합·분할(`cell.merge`·`cell.split`)

| 코드 | reason | 조건 |
|---|---|---|
| `INVALID_ARGUMENT` | `merge_range_out_of_table` | 영역이 표 밖이거나 `rowSpan`/`colSpan`이 0 |
| `INVALID_ARGUMENT` | `merge_single_cell` | 영역이 이미 한 칸 |
| `UNSUPPORTED` | `merge_cuts_merged_cell` | 영역이 기존 병합 셀의 일부만 덮음. `detail.cells[]`·`detail.cellCount` |
| `UNSUPPORTED` | `merge_mixes_header_cells` | 제목 셀(`header`)과 일반 셀이 섞임. `detail.cells[]` |
| `UNSUPPORTED` | `merge_leaves_empty_row`·`merge_leaves_empty_column` | 병합 뒤 셀이 시작하지 않는 행(`detail.row`)·열(`detail.column`)이 생김 |
| `UNSUPPORTED` | `merge_would_drop_content` | `content:"refuse"`인데 흡수되는 셀에 글(공백 포함)이나 개체가 있음. `detail.cells[]`에 `textPreview` 포함 |
| `UNSUPPORTED` | `merge_would_drop_cell_name` | 흡수되는 셀에 셀 이름이 있는데 `discard`가 아님 |
| `UNSUPPORTED` | `merge_content_unsupported` | `append`로 옮길 수 없는 내용(문단 밖 내용, 셀·행의 자체 이름공간 선언) |
| `UNSUPPORTED` | `delete_content_unsupported` | `discard`인데 흡수되는 셀에 그림·수식·필드·각주 등이 있음 |
| `UNSUPPORTED` | `no_mergeable_area` | 이 표에는 합칠 수 있는 영역이 없음(한 칸짜리 표, 한 행·한 열짜리 표 등). 조회의 `edits`에도 나옴 |
| `UNSUPPORTED` | `cell_not_merged` | 분할 대상이 병합 셀이 아님 |
| `UNSUPPORTED` | `row_height_undetermined` | 덮은 행의 높이를 다른 셀에서 알 수 없음 |
| `UNSUPPORTED` | `merge_loses_row_height` | 병합하면 어떤 행(`detail.row`)의 높이를 알려 주는 한 행짜리 셀이 남지 않고, 표의 높이들도 서로 맞지 않음 |
| `UNSUPPORTED` | `split_too_many_cells` | 분할이 새 셀을 1,024개보다 많이 만듦. `detail.newCells`·`detail.limit` |
| `UNSUPPORTED` | `cell_template_unsupported` | 분할할 셀이나 문단을 받을 셀의 구조(`subList`·첫 문단·첫 run)가 지원 밖 |

`table_geometry_unsupported`·`nested_table`·`table_cellzone_unsupported`·`wrong_kind`는 표 구조 명령과 같습니다.
배치에서 흡수된 셀을 뒤 단계가 가리키면 `TARGET_NOT_FOUND`/`step_reference_deleted`입니다.

## 응답 크기 초과(`response_too_large`)

JSONL·MCP 응답이 4 MiB를 넘을 때의 `RESOURCE_LIMIT` 진단입니다. `detail`은 `limitBytes`·`responseBytes`·`committed`입니다.

| 요청 | `ok` | 진단 | 결과 |
|---|---|---|---|
| 조회·`dryRun` | `false` | 오류, `committed:false` | 없음. 문서는 그대로 |
| 이미 반영된 편집·Undo·Redo | `true` | 경고, `committed:true`, `omittedDiagnostics`(뺀 진단 수) | `outcome`·`beforeVersion`·`afterVersion`·`historyEvicted`·`reportOmitted:true`만 |

## 0.4 문단·문서 생성(`paragraph.insert`·`paragraph.delete`·`document.create`)

새 `Code` enum은 추가하지 않습니다. 설계: [문서·문단 생성 설계](document-paragraph-creation-design.md) §10.

| 코드 | reason | 조건 |
|---|---|---|
| `INVALID_ARGUMENT` | `count_out_of_range` | `paragraph.insert`/`delete`의 `count`가 `1..=1024` 밖 |
| `INVALID_ARGUMENT` | `paragraph_count_out_of_range` | 삭제 구간이 그 컨테이너의 문단 열을 넘어감 |
| `UNSUPPORTED` | `paragraph_scope_unsupported` | 대상 문단의 컨테이너가 구역 루트도 표 셀 `hp:subList`도 아님(각주·미주·글상자 등) |
| `UNSUPPORTED` | `paragraph_template_unsupported` | `paragraph.insert` 대상에 첫 `hp:run` 또는 그 `charPrIDRef`가 없음 |
| `UNSUPPORTED` | `format_source_unsupported` | `paragraph.insert`의 `formatFrom` 문단에 `paraPrIDRef`·`styleIDRef`나 `charPrIDRef`가 있는 run이 없음, 또는 그 문단 모양의 `pageBreakBefore`를 끈 모양을 만들 수 없음(`itemCnt` 불일치 등) |
| `UNSUPPORTED` | `paragraph_before_section_property` | `position: "before"` 대상 문단이 `hp:secPr`를 담음 |
| `UNSUPPORTED` | `paragraph_delete_not_contiguous` | 삭제 구간에 문단이 아닌 형제 요소가 끼어 있음. `detail.element` |
| `UNSUPPORTED` | `paragraph_holds_table` | 삭제할 문단이 표(`hp:tbl`)를 담음. `detail.element` |
| `UNSUPPORTED` | `paragraph_content_unsupported` | 삭제할 문단에 글·탭·줄바꿈·줄 배치 캐시 외 요소(그림·수식·필드·도형·각주·`secPr`·`ctrl` 등). `detail.element`에 첫 위반 요소 이름 |
| `UNSUPPORTED` | `paragraph_would_empty_container` | 삭제 뒤 컨테이너에 문단이 0개. 능력 조회의 같은 reason과 실행 코드가 일치함 |
| `INVALID_REQUEST` | — | `position` 값 오류, `text`·`title`의 탭·줄바꿈·XML 금지 문자 |
| `TARGET_NOT_FOUND` | — | 없는 `target` |
| `UNSUPPORTED` | `wrong_kind` | `target`이 문단이 아님(표·셀 등) |
| `TARGET_EXISTS` | — | `document.create` 대상 경로가 이미 있음 |
| `PATH_NOT_ALLOWED` | — | `document.create` 경로가 출력 루트 밖·심볼릭 링크·보호된 입력 |
| `VERIFY_FAILED` | 검증 reason | 후보가 요청에서 독립 도출한 기대와 다름(문단 바이트·캐시·새 패키지 항목·순서) |

- 능력 조회(`edits`)의 `paragraph.insert`·`paragraph.delete` `reason` 값은 위 표와 같습니다. 요청 의존
  거절(`paragraph_before_section_property`, `paragraph_count_out_of_range`)은 노드 단위로 열거하지 않습니다.
- `document.create`가 만드는 문서에는 `Preview/PrvText.txt`가 없으므로 `stale.prvText`가 생기지 않습니다.
- 응답 필드(코드 아님): `paragraph[]`(`{command, entry, position, count, created[], removed[]}`),
  `document.create`의 `{path, sha256, bytes, entries, paragraphCount, title}`.

## 문단 여백·들여쓰기·간격(`paragraph.format`)

새 `Code` enum은 추가하지 않습니다.

| 코드 | reason | 조건 |
|---|---|---|
| `INVALID_ARGUMENT` | `margin_out_of_range` | 여백·간격이 `0..=200000` 밖, 또는 `indent`가 `-200000..=200000` 밖 |
| `INVALID_ARGUMENT` | `margin_not_representable` | 절반 값을 함께 저장하는 문단 모양에 홀수를 요청함 |
| `UNSUPPORTED` | `paraPr_shape` | `hh:margin`이나 요청한 항목이 없음, `hp:switch` 안 여백에 같은 항목이 되풀이됨, 단위가 `HWPUNIT`이 아님, 또는 `HwpUnitChar` 가지와 `hp:default` 가지가 1:2 관계가 아님 |

근거: `tests/fixtures/`의 `.hwpx`에서 두 가지를 모두 가진 문단 모양 737개의 다섯 항목이 전부 정확히
1:2였고(0이 아닌 쌍 1,359개), 고정 줄간격 값도 같은 비율이었다.

## 0.4 표 스타일 자원(`table.insert` 선택 필드·`cell.setFormat`)

새 `Code` enum은 추가하지 않습니다. 설계: [표 스타일 자원](table-style-resources-2026-11-08.md).

| 코드 | reason | 조건 |
|---|---|---|
| `UNSUPPORTED` | `table_style_resource_unavailable` | `createResources:false`에서 요청한 `borderFill`/`charPr`/`paraPr`와 정확히 같은 기존 정의가 없음. 정의 목록 누락/중복 ID/`itemCnt` 불일치도 이 reason이며, 목록·count 검사는 클론 바이트 생성 전에 끝난다 |
| `UNSUPPORTED` | `background_resource_unavailable` | `cell.setFormat` 기본 정책에서 같은 테두리·채우기의 기존 `borderFill`이 없음 |
| `UNSUPPORTED` | `complex_fill_unsafe` | `createResources:true`로 복제할 `borderFill`에 그림/그라데이션/비-`NONE` 해치/비영 알파 또는 알 수 없는/외부 네임스페이스 `fillBrush`/`winBrush` 속성·자식이 있어 평탄화하지 않고 거절. 복제하지 않는 경로는 같은 allowlist로 재사용을 거부하고 `*_resource_unavailable`을 씀 |
| `UNSUPPORTED` | `style_resource_id_exhausted` | 해당 종류의 다음 숫자 ID가 `u32` 범위를 넘음 |
| `UNSUPPORTED` | `table_style_resource_limit` | 한 작업/배치에서 새로 만들어질 **고유** 정의 수, 직렬화 바이트 또는 `apply` 전 단계별 상한 추정치가 남은 세션 예산을 넘음. 배치 상한은 요청 수가 아니라 고유 정의 수를 센다 |
| `TARGET_NOT_FOUND` | — | 명시한 `borderFillId`가 요청한 `borderFill` 종류에 없음(다른 종류의 같은 숫자 ID로 대체하지 않음) |
| `INVALID_ARGUMENT` | — | `headerRows > rows`, `headerBold`/`headerBackground` without `headerRows`, `columnAlign` 길이≠`columns`, `textHeightHwpunit` 범위 밖, 색 형식 오류, 숫자가 아닌 `borderFillId` |
| `INVALID_REQUEST` | — | `createResources`가 boolean이 아님(예: JSON `null`). 선택 필드의 `null`은 생략으로 처리 |
| `RESOURCE_LIMIT` | `table_style_resource_limit` | `hae_edit::preflight_edit_budget`가 `apply` 전에 남은 세션 예산을 초과한다고 판정 |
| `VERIFY_FAILED` | 검증 reason | 후보의 헤더/표가 독립 도출한 정의·ID·`itemCnt`·참조와 다르거나 요청 밖 자원/참조가 바뀜 |

`headerRows`는 스타일 전용입니다. `repeatHeader`나 `hp:tc/@header`를 바꾸지 않으므로 페이지 반복 머리행 진단·기능과 혼동하지 않습니다.

## `command.batch` 단계 참조(`$steps[N].<선택자>`)

새 `Code` enum은 추가하지 않습니다. 모두 `stage=validate`이며 `detail.failedStep`은 참조를 쓴 단계,
`detail.reference`와 `target`은 요청에 적힌 표현(최대 80자)입니다.

| 코드 | reason | 조건 |
|---|---|---|
| `INVALID_ARGUMENT` | `step_reference_syntax` | 정해진 문법이 아님(공백, 앞자리 0, 모르는 선택자 포함) |
| `INVALID_ARGUMENT` | `step_reference_order` | 자기 단계, 뒤 단계, 없는 단계를 가리킴 |
| `INVALID_ARGUMENT` | `step_reference_kind` | 그 단계가 해당 종류의 요소를 만들지 않음. `header.setText`·`section.*`의 `scope`에 쓴 경우 포함 |
| `INVALID_ARGUMENT` | `step_reference_out_of_range` | 문단·행·열 번호가 그 단계가 만든 범위 밖 |
| `TARGET_NOT_FOUND` | `step_reference_deleted` | 가리킨 요소를 중간 단계가 지움 |

참조는 맞지만 명령이 다른 종류를 요구하면 그 명령의 기존 사유(`wrong_kind`, `form_scope` 등)로 거절합니다.

## 셀 안 그림·수식 삽입의 거절 사유

`image.insert`·`equation.insert`가 돌려주는 `UNSUPPORTED`의 reason이다. `element.query`의 `edits`도 같은 값을 쓴다.

| reason | 뜻 |
|---|---|
| `object_scope_unsupported` | 구역 문단도 본문 표의 셀 문단도 아님(머리말·꼬리말·각주·글상자·캡션과 그 안의 표). `table.insert`는 셀 문단도 이 사유로 거절 |
| `nested_cell` | 다른 셀 안에 든 표의 셀 |
| `nested_table` | 안에 표가 들어 있는 셀 |
| `cell_single_empty_paragraph_required` | `position: "into"`인데 셀이 빈 문단 하나로 되어 있지 않음. detail.paragraphCount |
| `cell_layout_cache_before_run` | `into`인데 셀의 빈 문단에서 `hp:linesegarray`가 첫 run보다 앞에 있음. 그 문단에 `before`·`after`를 쓰면 됨 |
| `paragraph_template_unsupported` | `before`·`after`의 대상 문단에 run이 없거나 **첫** run에 `charPrIDRef`가 없음. 구역 문단과 `table.insert`도 같음 |
| `opaque_reference:…` | 대상 문단, 또는 `into`가 다시 쓰는 셀의 빈 문단을 엔진이 모르는 내용이 참조해 잠김 |
| `wrong_kind` | `into`에 문단을, `before`·`after`에 셀을 지정함 |
