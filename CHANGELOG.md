# 변경 이력

이 파일은 [Keep a Changelog 1.1.0](https://keepachangelog.com/ko/1.1.0/) 형식을 따른다.
버전 구분(엔진 버전, 명령 레지스트리 schemaVersion, 봉투·프로젝트 정수 schemaVersion)은
[docs/decisions/versioning.md](docs/decisions/versioning.md)를 본다.
근거는 git 기록, `docs/superpowers/specs/`의 설계서, `docs/decisions/`의 결정·검증 기록이다.
세 릴리스 모두 같은 브랜치에서 하루 이틀 간격으로 이어진 개발이어서, 경계는 설계서의 명령 수
(0.1은 21개, 0.2는 22개, 0.3은 57개)와 커밋 시점으로 잡았다.

## [Unreleased]

## [1.0.0-rc.1] - 2026-12-27

1.0 후보다. 한컴오피스 확인이 끝나면 1.0.0이 된다.

실제 문서 191개(한글 10~13이 저장한 양식과 보고서 등)로 시험하고 찾은 문제를 고쳤다.
무작위 편집과 망가진 입력으로 엔진 전체를 점검하고, 나온 문제를 고쳤다.

### 추가

- [호환 약속](docs/compatibility.md): 1.0부터 유지할 이름과 값, 바꾸는 규칙, 없애는 절차.
- 계약 시험: 명령, 입력·결과 스키마, 진단 코드와 사유를 `crates/hae-exec/tests/contract/v1.json`에 고정했다.
  늘어난 것과 깨진 것을 구분해 알린다. 안내서와 도구 설명에 적힌 사유도 목록에 있는지 확인한다. 0.3.0이 저장한 `.hwpwork`가 열리는지도 확인한다.
- `PATH_NOT_ALLOWED`의 `detail.inputRoot`·`detail.outputRoot`와 메시지가 설정된 두 폴더를 알려 준다.
- MCP `instructions`에 허용된 입력·출력 폴더가 들어간다. 그래서 `server/discover`의 `cacheScope`는
  `private`이다. `tools/list`는 전과 같이 `public`이다.
- `edits["cell.setSize"].modes`: 저장된 칸 크기가 서로 맞지 않아 한 축만 바꿀 수 있는 표에서 그 축
  (`width`나 `height`)을 알린다. 두 축이 다 되면 전처럼 나오지 않는다.
- 시험 `random_sequences`, `hostile_inputs`. 실행 방법은 `docs/testing.md`에 있다.

### 변경

- `expectedVersion`을 주면 문서를 읽는 모든 명령이 확인한다. 전에는 `element.get`, `table.get` 등 일부가 무시했다.
- `command.list`·`command.describe`에서 개발 기록이던 `supportedInStage1`을 뺐다. 쓸 수 있는지는 `available`이
  알려 준다. 레지스트리 `schemaVersion`은 `1.0.0`이다.
- 모든 명령의 `outputSchema`가 실제 결과를 적는다. 전에는 열기, 저장, 내보내기, 비교, 미리보기 등이
  `revision`만 적었고, 편집 결과의 `resourceChanges`, `intents`, `stale`, `dryRun` 등이 빠져 있었다.
  결과 자체는 그대로다.
- 입력 스키마에 받는 값과 범위를 적었다: `element.query`와 `document.layoutMap`의 종류,
  `paragraph.format`의 `alignment`·`lineSpacing`, `cell.setFormat`의 `background`, 여러 `limit`과 `pages`.
- 입력 스키마의 `default`가 실제 기본값을 적는다. 전에는 `limit`, `pages`, `includePng`, `includeSvg`, `lines`,
  `previewChars`, `maxExamples`, `includeNotes` 등이 `null`이거나 없었다. 동작은 그대로다.
- MCP `tools/list`의 `outputSchema`는 설명과 편집 보고(`intents`, `resourceChanges`, `stale`)의 안쪽 모양을 뺀
  사본이다. 전체는 `command_describe`가 준다. 목록 크기는 0.7.0과 비슷하다(약 346 KB, 0.7.0은 335 KB).
- 저장할 수 없는 요소를 편집하면 `VERIFY_FAILED` 대신 `UNSUPPORTED`와 조회가 알린 사유
  (`verify_no_top_level_paragraph`, `verify_invalid_references`)로 거절한다. 문서는 전과 같이 바뀌지 않는다.
- 모르는 요소나 속성이 `id`로 가리키는 개체가 문단·표 안에 있으면, 그 문단·표·셀의 편집을 된다고 알리고
  `VERIFY_FAILED`로 거절했다. 이제 `verify_opaque_reference`로 안 된다고 알린다.
- 중첩 표의 셀에 `cell.setText`를 쓰면 `VERIFY_FAILED` 대신 `UNSUPPORTED`/`nested_cell`로 거절한다.

### 수정

- `paragraph.format`이 설명에 적힌 `distributeSpace`를 거절하던 것을 고쳤다.
- 보고가 너무 커서 생략된 편집 응답(`reportOmitted`)이 자기 `outputSchema`와 맞지 않던 것을 고쳤다.
- `note.list`가 모르는 `kind`에 빈 목록을 돌려주던 것을 `INVALID_REQUEST`로 고쳤다.
- `document.validate`에서 `maxExamples`를 생략하고 받은 커서를 기본값 5와 함께 보내면 거절하던 것을 고쳤다.
- `section.list`와 `note.list`에 `limit: 0`을 주면 같은 `nextCursor`가 되풀이되던 것을 고쳤다. 1로 맞춘다.
- `command.batch`의 단계가 하나일 때도 `detail.failedStep`을 준다. 여러 단계일 때 원래 `detail`을 지우지 않는다.
- `text.replace`의 `range`·`insertAt`, `document.create`의 `title`·`paragraphs`는 `null`을 받지만 스키마가
  막고 있었다.
- 한글 12가 저장한 문서처럼 매크로 스크립트(`Scripts/`)가 문서 목차에 있는 파일을 `broken_manifest`로 거절하던
  것을 고쳤다. 스크립트는 해석하지 않고 원본 바이트 그대로 보존한다.
- 그림이 비어 있는 개체(`binaryItemIDRef=""`)가 있는 문서를 열 수 있다.
- 번호 없음 표시(`id="4294967295"`)가 있는 문서에 표·그림·수식을 넣을 수 있다. 전에는 번호가 다 찼다고
  거절했다.
- `paragraph.format`: 여백이 글자 단위(`CHAR`)로 저장된 문서와, 다른 도구가 만들어 두 가지의 값이 맞지 않는
  문서에서도 여백·들여쓰기·간격을 바꿀 수 있다. 전에는 `paraPr_shape`로 거절했다.
- 한 배치에서 같은 그림을 두 번 바꾸면 `VERIFY_FAILED`로 거절하던 것을 고쳤다. 마지막 그림이 남는다.
- 배치에서 탭 같은 제어만 있는 범위를 `controls:"preserve"`로 지우면 `VERIFY_FAILED`로 거절하던 것을 고쳤다.
  지울 글자가 없으므로 그 단계는 아무것도 바꾸지 않는다.
- `hasMargin`이 없는 셀이 있으면 셀·행·열 크기 변경을 거절하던 것을 고쳤다. 표의 안 여백을 쓴다.
- `cell.setFormat`의 `cellMargin`: `hasMargin`이 없는 셀에서 된다고 알리고 거절하던 것을 고쳤다.
  고친 셀에 `hasMargin="1"`을 넣는다.
- 할 수 없는데 된다고 알리던 것을 고쳤다: 새 표가 쓸 테두리·글자·문단 모양이나 스타일이 없는 문서의
  `table.insert`, 안 여백을 읽을 수 없는 표의 크기 변경, 셀 순서가 뒤섞였거나 닫는 태그가 없는 행이 있는
  표의 행·열 추가·삭제.
- `table.deleteRow`·`table.deleteColumn`: 아주 큰 `index`에서 패닉이 나던 것을 고쳤다(디버그 빌드).
- 문단이 많은 구역에서 편집 시간이 문단 수의 제곱으로 늘던 것을 고쳤다.
- `field.list`·`field.setText`: 필드가 많으면 시간이 필드 수의 세제곱에 가깝게 늘던 것을 고쳤다.
- `bookmark.list`·`memo.list`·`trackchange.list`·`document.validate`: 한 문단이나 구역에 표시·메모·모르는
  요소가 많으면 시간이 그 수의 제곱으로 늘던 것을 고쳤다. 결과는 같다.
- `text.replaceAll`과 조회: 한 문단에 바꿀 곳이 많거나, 글자 없이 탭·책갈피 같은 제어만 많으면 시간이
  그 수의 제곱으로 늘던 것을 고쳤다. 결과는 같다.
- 큰 병합 셀을 선언한 표가 있으면 조회가 오래 걸리던 것을 고쳤다.
- 요청마다 모든 명령의 스키마를 다시 만들던 것을 한 번만 만들게 했다.

## [0.7.0] - 2026-12-26



실제 공개 양식 7종으로 끝까지 작업해 보고 막힌 곳을 고쳤다
([기록](docs/decisions/form-scenarios-2026-12-26.md)). 한컴오피스 확인은 하지 않았다.

### 추가

- `table.insert`와 `cell.setFormat`의 `verticalAlign`(`TOP`·`CENTER`·`BOTTOM`). 생략하면 전과 같다.
- 결과 `structure[].respanned`: 행을 넣거나 지워 늘거나 준 병합 셀과 새 `rowSpan`.
- `intents[].fontPicks`: 한 언어에 같은 이름의 글꼴이 여럿일 때 쓴 정의.
- `form.fill` 사유 `target_holds_field`: 값 칸이 누름틀이면 `field.setText`로 채울 문단을 알린다.
- `FORMAT_COLLAPSED`의 `detail.visibleStart`: 바꾼 범위가 모양이 다른 공백으로 시작할 때.
- 시험 `form_scenarios.rs`: 양식별로 편집, 내보내기, 다시 열기, 원본까지 Undo.
- 설치용 묶음: CI 작업 `release-build`가 Linux x86_64(`.tar.gz`)와 Windows x86_64(`.zip`) 묶음을 만들고,
  Rust와 저장소가 없는 환경에서 풀어 문서 생성·표 삽입·저장·재열기를 `hae`와 `hae-mcp`로 확인한다.
  작업 결과물로만 올리며 GitHub Release는 만들지 않는다.
- 묶음에 짧은 설치 안내, 외부 코드와 OWPML 이름 사전의 라이선스 고지, 빌드 정보가 들어간다.
  HAE 자체의 LICENSE는 아직 없어서 묶을 때 경고한다.

### 변경

- `table.insertRow`: 세로 병합 셀 안쪽에 넣으면 그 셀이 늘어난다. 전에는
  `insert_inside_merged_cell`이나 `no_simple_template_line`으로 거절했다.
- `table.deleteRow`: 지울 행 안에 다 들어 있는 병합 셀은 함께 지우고, 위에서 내려온 병합 셀은 줄인다.
  병합 셀이 시작하는 행만 지우는 요청은 계속 `merged_cell_blocks_delete`다. 행 높이를 알 수 없으면
  `row_height_undetermined`다.
- `text.format`의 `font`: 한 언어에 같은 이름이 여럿이면 글자 모양이 가장 많이 쓰는 정의를 고른다.
  1등이 동점일 때만 `font_ambiguous`로 거절하고 `detail.useCounts`를 준다.
- `columnAlign`이 `paragraph.format`과 같은 소문자 이름도 받는다.
- README 빠른 시작을 내려받기, 점검, 연결, 첫 요청 순서로 다시 썼다. 소스 빌드는 뒤로 옮겼다.
  묶음을 푸는 명령, 전체 경로를 쓴 요청 예시, Ubuntu에서 미리보기 격리가 막힐 때의 확인 방법을 넣었다.
- `release-build`가 쓰는 액션은 커밋으로, 컨테이너 이미지는 digest로 고정했다.

### 수정

- `table.insert`의 `cells` 설명이 실제 형식(행마다 배열)과 달랐다.
- 표가 문단 밖에 있는 문서에서 `cell.setText`가 조회와 다른 사유로 거절하던 것을 맞췄다.
- `table.deleteRow`: 저장된 표 높이가 행 높이 합보다 작은 표(여러 쪽에 걸친 표)에서 묶음 삭제가
  `table_geometry_unsupported`로 거절되거나 너무 작은 표 높이가 남던 것을 고쳤다. 이런 높이에서는
  지운 행을 빼지 않는다.
- `table.deleteRow`: 한 행만 남은 병합 셀이 지운 행의 높이를 갖고 있던 것을 고쳤다.
- `table.insertRow`: 제목 행 바로 아래에 넣을 때 아래 행에 세로 병합이 있으면 제목 행을 복제하던 것을
  고쳤다. 설명대로 아래 행을 복제한다.
- `merged_cell_blocks_delete` 메시지와 설명이, 병합을 나누고 첫 행을 지우면 라벨을 다시 써야 한다고
  알려 준다.
- 필드, 잘린 그림, 없는 음영 자원을 거절할 때 메시지가 쓸 수 있는 방법을 알려 준다.
- Windows에서 `--input-root`·`--output-root`를 생략하면 `command.list`까지 실패하던 것을 고쳤다. 기본값이
  시스템 임시 폴더로 바뀌었다. Linux의 기본값은 그대로 `/tmp`다.

## [0.6.0] - 2026-12-26

한컴오피스에서 열어 보는 확인은 1.0 전으로 미뤘다.

명령 수는 69개다(0.5.0은 67개).

### 추가

- `cell.merge`: 표의 직사각형 영역을 한 칸으로 합친다. 왼쪽 위 칸이 `nodeId`·내용·속성을 유지한다.
  흡수되는 칸에 내용이 있으면 기본으로 거절하고, `content:"append"`는 문단을 바이트와 `nodeId` 그대로
  옮기며, `content:"discard"`만 지운다.
- `cell.split`: 병합 셀을 원래 칸들로 나눈다. 크기는 표의 열 너비와 행 높이에서 구하고, 알 수 없으면
  거절한다. 한 번에 새 칸 1,024개까지다(`split_too_many_cells`).
- 결과의 `cellSpans`: 병합·분할 단계마다 남은 칸, 생긴 노드, 사라진 노드, 옮긴 문단.
- `element.query`의 `edits`에 표의 `cell.merge`, 셀의 `cell.split`.
- `image.insert`·`equation.insert`를 표 셀 안에서 쓸 수 있다. 셀 문단을 대상으로 `before`·`after`를 주면
  그 셀에 새 문단을 만들고, 셀을 대상으로 `position:"into"`를 주면 셀의 빈 문단 안에 넣는다. `into`는
  문단을 늘리지 않고 원래 `nodeId`를 유지하며, 담은 문단을 `objects[].carrier`로 알린다. 병합된 셀도 된다.
  셀에 빈 문단 하나만 있지 않으면 `cell_single_empty_paragraph_required`로 거절한다. `table.insert`는
  전처럼 구역 문단 옆에만 넣는다.
- 진단 `OBJECT_WIDER_THAN_CELL`(경고): 셀에 넣은 개체가 셀 안쪽 너비보다 넓을 때 들어갈 수 있는 너비를
  알린다. 크기는 바꾸지 않는다.
- `element.query`의 `edits`: 셀에도 `image.insert`·`equation.insert`가 나온다.

### 변경

- 배치가 거절될 때 `detail`의 `nodeId`가 그 배치 안에서만 있던 노드를 가리키면 `null`로 낸다.
- 이미 반영된 편집의 응답이 4 MiB를 넘으면 `ok:false` 대신 `ok:true`와 새 버전, 경고
  `response_too_large`(`committed:true`)를 돌려준다. 전에는 거절된 것처럼 보였다. 조회와 `dryRun`은
  그대로 오류다.
- 큰 표의 셀 조회가 셀 수의 제곱으로 느려지지 않는다. 셀 3,005개 조회가 개발 빌드에서 50초에서
  0.11초로 줄었다.

### 수정

- `table.insert`·`image.insert`·`equation.insert`: 첫 run에 `charPrIDRef`가 없는 문단을 `element.query`가
  가능하다고 알리던 것을 고쳤다. 실행은 전에도 거절했으며, 사유가 `object_template_unsupported`에서
  `paragraph_template_unsupported`로 바뀌었다.

### 알려진 한계

- 합친 뒤 어떤 행이나 열에서 시작하는 칸이 없어지는 병합, 다시 나눌 때 필요한 행 높이를 잃는
  병합(`merge_loses_row_height`)은 거절한다. 병합 결과의 한컴 확인은 아직이다.

## [0.5.0] - 2026-12-26

명령 67개. 한컴오피스에서 열어 보는 확인은 1.0 전으로 미뤘다.

### 추가

- `text.format`의 `props.font`: 문서에 이미 있는 글꼴을 이름으로 지정한다. 그 이름이 글꼴 목록에 있는
  언어만 바꾸고, 바꾼 언어를 `intents[].fontLanguages`로 알린다. 새 글꼴은 등록하지 않으며 없는
  이름은 쓸 수 있는 이름 목록과 함께 `font_not_in_document`로 거절한다.
- `text.format`의 `props.script`: `superscript`·`subscript`·`normal`.
- 진단 `FONT_ALREADY_SET`(안내): `props.font` 요청이 바꾼 것이 없을 때 그 글꼴이 있는 언어와 없는 언어를
  알린다.
- `style.list`의 `kind:"fontFace"`: 문서에 있는 글꼴 이름과 언어를 조회한다. 한 언어에 두 번 정의되어
  `text.format`이 거절하는 이름은 `ambiguous:true`로 표시한다. `kind`를 생략한 결과는
  이전과 같다.
- `element.query`의 `includeText`·`limit`·`cursor`: 문단과 셀의 전체 글자를 한 번에 읽는다. 응답 한도에
  맞춰 쪽을 나누고(`total`, `nextCursor`), 하나가 한도보다 크면 `textTruncated`와 나머지를 읽을 요청
  `textContinuation`을 준다. MCP에서는 도구 이름과 `documentId`까지 채워 그대로 호출할 수 있다. 세 값을 모두 생략한 응답은 이전과 같다.
- `text.format`의 `range` 생략: 문단 전체에 적용한다. 글자 모양이 여럿인 문단은 모양마다 새 `charPr`를
  하나씩 만들거나 재사용한다. 빈 문단은 `INVALID_RANGE`(`empty_paragraph`)로 거절한다.
- `paragraph.format`의 `marginLeft`·`marginRight`·`indent`(음수는 내어쓰기)·`spacingBefore`·
  `spacingAfter`. 정렬·줄간격·쪽 나눔 플래그와 한 요청에 섞을 수 있고 문단 모양은 하나만 추가한다.
  한컴 문서는 `HwpUnitChar` 가지에 `hp:default`의 절반을 저장하므로 가지마다 제 단위로 쓰고, 그 관계를
  확인할 수 없는 모양은 `UNSUPPORTED`(`paraPr_shape`)로 거절한다.
- `element.get`의 `paragraphFormat`: 문단의 현재 줄간격·여백·들여쓰기·간격·쪽 나눔 플래그. 알 수 없는
  값은 `null`이다.
- `paragraph.insert`의 `formatFrom`: 새 문단의 문단 모양·스타일·글자 모양을 기준 문단 대신 지정한
  문단에서 가져온다. 생략하면 결과 바이트가 이전과 같다. 원본 모양의 `pageBreakBefore`를 끌 수 없는
  문서에서는 쪽 나눔을 들여오는 대신 `UNSUPPORTED`(`format_source_unsupported`)로 거절한다.
- `command.batch`에서 앞 단계가 만든 요소를 `$steps[N].<선택자>`로 가리킨다. 표를 넣고 그 셀을 채우고
  칠한 뒤 표 아래에 문단을 붙이는 일이 배치 하나, Undo 한 번으로 끝난다. 선택자는 `paragraph[i]`,
  `table`, `cell[r][c]`, `cell[r][c].paragraph[i]`, `equation`, `picture`, `carrier`다. 검증기는 편집기가
  알려 준 위치를 받지 않고 요소의 위치를 스스로 계산한다. 응답에 `references`가 추가된다(참조를 쓴
  배치에만). `hae script`에서도 스크립트 변수와 섞어 쓸 수 있다.

### 수정

- `text.format`: 글자로 저장된 탭·줄바꿈이 범위에 있으면 저장 단계의 `VERIFY_FAILED` 대신
  `UNSUPPORTED_CONTENT_IN_RANGE`(`raw_control_character`)로 미리 거절한다.
- 같은 배치에서 그림을 교체한 뒤 그 위에 문단이나 개체를 넣으면 검증기가 맞는 편집을 거절하던 문제.

## [0.4.0] - 2026-12-26

명령 67개. 한컴오피스에서 열어 보는 확인은 1.0 전으로 미뤘다([로드맵](docs/ROADMAP.md)).

### 추가

- `document.layoutMap`: 설정된 rhwp의 추정 조판으로 문단·표·셀·그림이 몇 쪽에 있는지 조회한다.
  읽기 전용이며, 증명하지 못한 노드는 쪽 번호를 지어내지 않고 `unmappedGroups`에 사유별로
  보고한다. 실제 한컴 쪽수와의 일치는 보장하지 않는다(`nativeComparison=not_checked`).
- 표·그림·수식 생성: `table.insert`, `image.insert`, `equation.insert`와 표 전체를 지우는
  `table.delete`. 기준 문단의 앞이나 뒤에 새 문단을 만들어 넣는다.
- `table.insert`의 선택 서식(머리행 굵게·음영, 글자 크기, 열 정렬, 테두리)과 `cell.setFormat`의
  배경 자원 생성. 새 자원은 `createResources:true`일 때만 만들고, 기존 정의는 고치지 않는다.
- `cell.setText`의 `allowParagraphCountChange`: 셀 문단 수를 바꿔 채운다. `paragraphSources`로
  결과 문단마다 서식을 가져올 원본 문단을 고른다. 두 값을 생략하면 이전처럼 문단 수가 같아야 한다.
- 탭이 든 문단 편집과 탭 앞뒤 삽입(`text.replace`의 `insertAt`·`controlsPlacement`). 새 탭의 모양은
  같은 문단이나 같은 탭 설정의 문단에서 복사하고, 폭을 다시 계산하지 않았음을 경고로 알린다.
- 수식 경고 `EQUATION_FONT_PREFIX_AMBIGUOUS`: `RMS`처럼 앞부분이 글꼴 명령(`rm`)으로 읽히는
  수식을 알린다. 스크립트를 바꾸거나 거절하지 않는다.
- 0.4 기능 2호 — 수식 크기 측정·문단 쪽 나눔: `equation.measure`(문서 없이 설정된 격리
  rhwp로 HWP 전용 스크립트의 HWPUNIT 상자를 측정, `nativeComparison=not_checked`, 추정
  fallback 없음)와 `paragraph.format`의 선택 플래그 `keepWithNext`·`keepLines`·
  `widowOrphan`·`pageBreakBefore`(기존 `hh:breakSetting` 값만 `1`/`0`; 요소·속성이 없으면
  `UNSUPPORTED`/`paraPr_shape`). 삽입 네임스페이스도 고쳤다: `paragraph.insert`는 복제한
  run의 prefix로 `t`를 만들고, `table.insert`는 기본 네임스페이스 구역에 지역 `xmlns:hp`를
  선언한다.
- `scripts/benchmark_object_batch.py`: 설치 릴리스 바이너리로 개체 일괄 삽입 시나리오를
  한 호출로 측정·검증하는 하네스(출처 manifest·출력 바이트 상한·재열기·리비전 검증).
  속도 개선을 주장하지 않는다.
- 게이트·미검증 기록: `docs/decisions/perfection-integration-2026-10-19.md`.
- `document.validate`(카탈로그 MT-13): 열린 문서를 한컴의 공개 OWPML 모델
  (`hancom-io/hwpx-owpml-model`, Apache-2.0)의 요소·속성 이름과 대조하고, 참조 무결성
  (`charPrIDRef`·`paraPrIDRef`·`styleIDRef`·`nextStyleIDRef`·`borderFillIDRef`), 패키지 필수 항목,
  `itemCnt`/`fontCnt`/`secCnt` 불일치, 중복 자원 id, 안 쓰이는 자원을 `code`·`severity`·`reason`·
  `count`·`examples`로 보고한다. 읽기 전용(`category: Query`, `mutatesContent:false`)이며
  `expectedVersion`·요청 순번·이력이 없다. `scope`·`cursor`·`maxExamples` 지원.
  사전은 `crates/hae-model/data/owpml-dictionary.json`(생성: `scripts/owpml_dictionary.py`),
  근거·실측·한컴 게이트는 `docs/decisions/document-validate-2026-10-19.md`와
  `docs/decisions/document-validate-hancom-open-2026-10-19.md`에 있다.
- `Limits::max_validate_elements`(기본 1,000,000): `document.validate`가 훑는 XML 요소 방문 한도.
  넘으면 `RESOURCE_LIMIT`(`reason: validate_scan_limit`)으로 거절하고 부분 결과를 돌려주지 않는다.
- `crates/hae-exec/tests/documentation.rs`: `docs/user-guide.md` 부록 색인(명령 수·이름·MCP 도구
  이름·분류·문서 변경 여부)을 레지스트리와 대조하는 시험.

- 0.4 기능 1호 — 문서·문단 생성: `paragraph.insert`(기준 문단 앞/뒤에 `count`개 문단,
  문단 모양·첫 run 글자 모양 복제, 새 nodeId), `paragraph.delete`(같은 컨테이너의 문단
  연속 삭제, 표·개체·필드·각주·구역 속성 문단 거절), `document.create`(제목·문단 목록으로
  최소 HWPX 패키지를 처음부터 만들어 출력 루트에 새 파일로 공개, `document.export`와 같은
  경로 격리·덮어쓰기 금지, 독립 검증 통과 후 공개).
- 노드 생성 계약 확장: `NodeRemap`(`TableRemap` | `ParagraphRemap`)과
  `Document::rebuild_node_structure`, 편집기/검증기 공용 문단 능력 술어(광고·실행 일치).
- 독립 검증기 `hae-verify/src/paragraph_structure.rs`·`create.rs`(원본/요청만으로 기대
  바이트·기대 패키지 전체를 재도출, 편집기 산출물 미사용)와 변조 거절 시험.
- `document.open`이 HWPX를 입력 루트 다음 **출력 루트**에서도 찾는다(만든 문서 바로 열기).
- 합성 픽스처 `tests/fixtures/paragraph/`(+생성기·결정론 확인)와 `document.create`
  구조 검사기 `tests/fixtures/created/check_created.py`.
- 설계·게이트 기록: `docs/decisions/document-paragraph-creation-design.md`,
  `document-paragraph-creation-hancom-gate-2026-10-19.md`.
- 시험 비의존성 수정: `annotations`·`readonly_queries`가 저장소 밖(`spikes/work/`) 로컬
  입력이 없으면 SKIP한다(`tables.rs`와 같은 규칙). 레지스트리 시험이 명령 수를 상수 대신
  `COMMAND_NAMES`와 비교한다.
- **미리보기 도구 자동 탐색**: `HAE_RHWP`가 없어도 실행 파일 옆, `../bin`, 개발 트리
  (`spikes/vendor/rhwp-src/target/{release,debug}`), `PATH` 순서로 `rhwp`를 찾는다.
  `HAE_BWRAP`·`HAE_FONT_DIR`·`HAE_RASTER`도 같은 원칙으로 기본값을 찾는다. 명시한 환경 변수는
  항상 최우선이며 값이 그대로 쓰인다. 탐색은 `HAE_RENDERER_DISCOVERY=0`으로 끌 수 있다.
- **진단 개선**: `doctor`가 도구별 `path`·`source`(고른 규칙)·`searched`(살펴본 후보와 판정)·
  `guidance`와 `checks.discovery`·`checks.platformIsolation`을 보고한다.
  `RENDERER_UNAVAILABLE`의 주요 사유 메시지에 해결 방법 한 줄이 들어가고,
  `renderer_not_configured`의 `detail`에 살펴본 후보 목록이 실린다.
- **Windows opt-in 미리보기**: `HAE_ALLOW_UNSANDBOXED_PREVIEW=1`(기본값은 거절)로만 격리 없이
  실행하며, 결과에 `SANDBOX_UNVERIFIED` 경고와 `metadata.sandbox`(강제/미강제 목록,
  `jobObject.applied:false`)를 남긴다. PNG는 제공하지 않는다(`PNG_UNAVAILABLE`).
- 문서: [플랫폼별 격리 보장](docs/decisions/renderer-isolation-platforms.md).

### 변경

- 새 표의 셀 여백 기본값이 0이던 것을 한컴 기본값(좌우 510, 상하 141 HWPUNIT)으로 바꿨다.
  여백이 셀의 절반을 넘게 되는 작은 셀은 이전처럼 0이다.
- `document.create`로 만든 문서에 넣은 표에 테두리 선이 없던 문제를 고쳤다. 새 문서 틀에 실선 테두리
  정의를 함께 넣는다.
- 새 문단·표·그림·수식이 기준 문단의 쪽 나눔·단 나눔을 복제해 빈 쪽을 만들던 문제를 고쳤다.
- Windows(PR #9): 저장·내보내기가 파일을 쓰고도 `SAVE_DURABILITY_UNCERTAIN`을 돌려주던 문제(#1),
  경로 거절 문구(#5)를 고쳤다. 지워졌다 다시 만들어진 잠금 파일을 `PROJECT_LOCKED`로 보고한다(#8).
- PR #9: `element.query`의 `kind:"cell"`+`textContains`가 셀을 찾는다(#2). 문단·셀이 아닌 `kind`와
  함께 쓰면 `INVALID_REQUEST`다. `note.list`에서 자동 번호 자리표시를 뺐고(#3), `style.list`가 번호
  머리의 상속 표시를 미해결 참조로 세지 않는다(#4).
- 미리보기 실패 메시지의 해결 안내(`renderer_missing`, `sandbox_unverified`,
  `raster_worker_missing`, `raster_worker_not_configured`).
- 기존 "렌더러 미설정" 시험은 `HAE_RENDERER_DISCOVERY=0`을 명시해 결정적으로 만들었다.
- `crates/hae-exec/tests/preview.rs`, `crates/hae-mcp/tests/{renderer_env,protocol_conformance}.rs`,
  `crates/hae-cli|hae-jsonl/tests/renderer_env.rs`를 Unix 전용으로 표시해 Windows 크로스
  `cargo check --tests`가 통과한다(동작 변화 없음).

### 하지 않은 것

- Linux 격리 계약(bwrap·`prlimit`·자기 점검)은 바꾸지 않았다. `HAE_ALLOW_UNSANDBOXED_PREVIEW`는
  Linux에서 무시된다.
- `metadata.coverage`는 `unknown`을 유지한다. 렌더러가 그리지 못한 요소를 보고하지 않으므로
  실제 값을 계산할 근거가 없다(사유는 [어댑터 메모](docs/decisions/stage3-adapter-notes.md)).
- Windows Job Object 상한(메모리·프로세스 수·CPU 시간)은 적용하지 않았다. `unsafe_code = "forbid"`
  아래에서 FFI가 필요하기 때문이며, 값만 선언하고 `applied:false`로 보고한다.

## [0.3.0] - 2026-10-18

기능 계약은 [0.3 설계서](docs/superpowers/specs/2026-10-18-hwpx-engine-0.3-design.md)다.
명령은 22개에서 57개로 늘었다. 이 목록은 등록과 시험의 범위이며, 모든 문서·인자에서
성공한다는 뜻이 아니다(§9 현재 한계).

### 추가

- 조회 명령: `document.stats`, `section.list`, `section.getPage`, `note.list`, `style.list`,
  `table.get`, `picture.list`, `equation.list`, `equation.get`, `field.list`, `link.list`,
  `trackchange.list`, `bookmark.list`, `memo.list`. 페이지 조회는 revision에 묶인 cursor를 쓴다.
- `document.exportText`: 현재 문서를 Markdown 또는 HTML 새 파일로 내보낸다(원본·이력 불변).
- `hwp5.inspect`와 새 crate `hae-hwp5`: HWP 5.0 파일 헤더와 문단 텍스트를 읽기 전용으로 조회한다.
- 서식·구조 편집: `text.format`(글자 서식), `paragraph.setStyle`, `header.setText`, `image.fit`,
  `section.setPage`, `section.setPageNumbering`, `section.setVisibility`.
- 표 편집: `table.setColumnWidths`, `table.setRowHeights`, `cell.setSize`, `cell.setFormat`,
  `table.insertRow`, `table.deleteRow`, `table.insertColumn`, `table.deleteColumn`(기존 표 안의
  셀·문단만 새로 만든다. nodeId 사상 TableRemap과 Undo/Redo ID 복원 포함).
- 수식·필드: `equation.setScript`, `equation.setProperties`(PrvText 유일 일치 치환, 아니면 보존+stale),
  `field.setText`(CLICK_HERE·HYPERLINK 결과 채우기), `form.fill`(라벨 기반 양식 채우기).
- 명령 descriptor의 MCP `annotations` 힌트와 레지스트리 상수 `REGISTRY_SCHEMA_VERSION`.
- `docs/decisions/versioning.md`(버전 축과 migration 정책), 한컴 공식 문서 기능 카탈로그,
  경쟁 분석(`docs/research/competitive-gap-analysis.md`).
- Windows 이식성: `hae-project`의 루트 I/O를 `io/{unix,windows}`로 분리하고
  `x86_64-pc-windows-gnu` 대상의 `cargo check`를 통과시켰다.
- `scripts/check.sh`가 렌더러 유무를 출력하고, 렌더러가 필요한 실제 시험 13건
  (executor preview 4, adapter 9)을 없으면 명시적으로 SKIP, 있으면 실행한다.
- GitHub Actions CI(`.github/workflows/ci.yml`).

### 변경

- 엔진 패키지 버전과 `command.list`/`command.describe`의 descriptor `schemaVersion`이 모두 `0.3.0`이다.
  descriptor 버전은 이제 별도 상수이며 엔진 버전과 독립적으로 관리한다. JSON-lines/MCP 봉투와
  `.hwpwork`의 정수 `schemaVersion`은 1을 유지한다.
- 표 치수 광고와 검증은 수정하는 축 단위로 판정한다. 수정하지 않는 축의 합 불일치나 상대 크기는
  편집을 막지 않는다.
- Windows에서는 렌더러 격리를 보장할 수 없으므로 미리보기를 `RENDERER_UNAVAILABLE(sandbox_unverified)`로
  거절한다(fail closed).
- 이미 실제 렌더러를 쓰는 시험을 모두 `#[ignore]`로 분리해 렌더러 없는 검사와 섞이지 않게 했다.

### 수정

- 표 치수 광고가 요청 축 모순을 true로 내보내던 문제와 반대 축 불일치로 정상 편집이 거절되던 문제.
- 조회 pagination이 끝에서 되돌아 감기던 문제와 게이트 로그를 최신 것만 보관하도록 한 문제.
- Windows에서 프로젝트 I/O가 이식되지 않던 문제.
- 수식 속성 oracle의 nullable 공개 필드 불일치.

### 알려진 한계

- Windows 한컴오피스 2024에서 0.3 산출물의 열기·저장·재열기는 실기 검증하지 않았다. 한컴 판정은
  Linux 한컴 2020 Beta 한 빌드에서만 얻었고, Windows 실기는 Stage 0 S4(원본·캐시 변형 12개) 1차 기록뿐이다.
  Windows에서는 빌드와 편집·내보내기·검증만 되고 미리보기(SVG/PNG)와 렌더러 기반 `page_info`는 쓸 수 없다.
- rhwp가 계산한 쪽수와 한컴의 쪽수가 다를 수 있다. 문단 줄 배치 캐시를 지운 문서를 rhwp가 자체 규칙으로
  나누기 때문이다. `nativeComparison`은 별도 Windows 근거가 생기기 전까지 `not_checked`다.
- 보도자료 편집본에서 한컴이 "- 3 -"만 있는 3쪽 빈 쪽을 만든다. 편집 때문인지 한컴의 재조판 때문인지 확정하지
  못했다.
- 새 문서와 새 문단을 만들 수 없다. 새로 만드는 노드는 기존 표 안의 셀·문단으로 한정한다.
- 표 구조 편집은 중첩 표·cellzoneList·병합과 겹치는 삭제·지원 밖 템플릿을 거절한다. 노드 outline에는
  새 명령 34개 전부의 capability가 실려 있지 않다.
- HWP5는 읽기만 되며 편집·저장은 하지 않는다. Python oracle은 설계서 §8의 범위만 판정한다.
- 이번 시험은 공개·합성 문서와 일부 로컬 문서 범위이며 사용자 문서 전반의 성공을 보증하지 않는다.

## [0.2.0] - 2026-10-18

설계는 [0.2 설계서](docs/superpowers/specs/2026-10-18-hwpx-engine-0.2-design.md)다. 명령은 21개에서
22개가 되었다. 워크스페이스 버전 문자열은 `ec87953`에서 0.2.0이 되었고 MCP 완성 작업까지 같은 문자열로 이어졌다.

### 추가

- `text.replace`: grapheme 위치 삽입(길이 0 범위), 빈 문단 삽입,
  `controls: "preserve"`로 개체·탭·줄바꿈을 남기는 범위 교체.
- `cell.setText`: 병합 셀 편집, 다문단 셀의 `paragraphs` 배열(문단 수는 유지).
- `text.replaceAll`: 정확한 일치를 겹치지 않게 골라 원자적으로 교체한다. 건너뜀은 `MATCHES_SKIPPED`
  경고로 사유와 위치를 알린다.
- 편집 가능 여부 광고: `textSpans`, `modes`, `requires` 등 대상별 capability와 사유.
- 필드 경계 거절과 기존 개체 옆 삽입.
- MCP 서버 완성: 프로토콜 4개 버전(2025-03-26부터 2026-07-28) 협상, 도구 annotations, 배포 진단
  `hae-mcp doctor`.
- 독립 검증: 별도 Python oracle과 버전이 붙은 명령 계약, MCP 평가 스크립트(`scripts/evaluate_mcp.py`).
- 한컴 열기 확인 기록(Linux): v0.2 출력 4건, MCP 출력, 폼 채우기 등.

### 변경

- 레지스트리 descriptor `schemaVersion`이 `0.2.0`이 되었다. 봉투와 프로젝트 정수 버전은 1이다.
- `docs/user-guide.md`를 0.2 편집 동작에 맞췄다.
- 미리보기 폰트 사전 점검을 `doctor`와 공유한다.

### 수정

- 광고한 편집 범위가 verifier가 지원하는 범위보다 넓던 문제(`2874c19`).
- 세션 메모리 예산이 보관 중인 검증 로그를 세지 않던 문제.
- MCP 최신 프로토콜의 캐시 메타데이터와 schema 계약, 문서 선택·탐색 후속 문제(M3·M4 검증 후속).
- 이전 fixture에 header.xml과 해석되는 shape 참조가 없던 문제.

### 알려진 한계

- Windows 한컴 2024에서 0.2 산출물의 열기·저장·재열기는 실기 검증하지 않았다. 한컴 열기 판정은 Linux에서만 했다.
- rhwp 쪽수와 한컴 쪽수가 다를 수 있다. 캐시를 지운 계획서는 rhwp가 19쪽을 20쪽으로 배치했다.
- 보도자료의 3쪽 빈 쪽 원인은 미확정이다(한컴 PDF에서 "- 3 -"만 있는 쪽).
- 새 문서·새 문단 생성과 문단 수 변경은 할 수 없다.
- 공개 합성 범위 밖의 일부 사용자 문서에서 dangling 스타일 참조처럼 원본 결함 때문에 편집이 막힌다.

## [0.1.0] - 2026-10-17

설계는 [0.1 설계서](docs/superpowers/specs/2026-10-16-hwpx-engine-0.1-design.md)다. 명령 21개.

### 추가

- 기존 HWPX 문서의 구조를 보존하는 편집 코어. crate: `hae-diag`, `hae-zip`, `hae-xml`,
  `hae-package`, `hae-model`, `hae-edit`, `hae-verify`, `hae-project`, `hae-exec`.
- 원문 바이트 보존, 무편집 내보내기 바이트 동일, 안정 ID, `.hwpwork` 프로젝트 저장·재열기.
- 명령: `text.replace`, `paragraph.format`, `cell.setText`, `image.replace`, 조회
  (`document.inspect`, `element.query/get`), `command.batch`, `history.undo/redo/clear`, `document.snapshot`,
  `snapshot.release`, `document.diff`, `document.export`, `project.save`, `document.open/close`,
  `command.list/describe`, `document.preview`.
- 원자적 commit, `dryRun`, 정확한 Undo/Redo, 독립 검증기 `hae-verify`.
- 인터페이스: CLI(`hae script`, `hae run`), JSON-lines 서버(`hae-jsonl`), MCP stdio 서버(`hae-mcp`).
- 격리된 rhwp 미리보기 어댑터(`hae-render-rhwp`): bubblewrap 샌드박스, SVG 안전 검사, PNG 변환 worker.
- 스파이크 S1~S4 결과와 한컴 상호 운용 확인 기록(Linux).

### 변경

- 이미지 추가 때 미디어를 embedded로 표시하고 그림 기하를 HWPUNIT으로 쓴다.
- 미리보기 격리와 쿼터 인지 오케스트레이션을 강화했다.
- MCP 문서 선택과 흐름 검토 결정을 반영했다.

### 알려진 한계

- Windows 한컴 2024 실기 검증은 보류했다. Stage 0 S4의 Windows 1차 기록(12 입력의 열기·재저장·재열기)만 있다.
- rhwp 쪽수와 한컴 쪽수가 다를 수 있다. 줄 배치 캐시를 지운 문서에서 rhwp가 쪽을 더 만든 사례가 있다.
- 보도자료 편집본의 한컴 3쪽 빈 쪽("- 3 -"만 있는 쪽)은 원인 미확정이다.
- 새 문서와 새 문단을 만들 수 없고 기존 구조 안에서만 바꾼다. 미리보기는 Linux(bubblewrap)에서만 된다.
