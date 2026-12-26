# 단계 3 rhwp 어댑터 구현 메모 (작업 3-2~3-5)

작성: 2026-10-16, Sonnet 5.5. 코드: `crates/hae-render-rhwp/`, `crates/hae-exec/src/preview.rs`(+ `session.rs`의 `handle_preview`).

## 설정과 격리

- rhwp와 bwrap 경로, 폰트 폴더는 `AdapterConfig`(또는 `HAE_RHWP`, `HAE_BWRAP`, `HAE_FONT_DIR`)로 명시한다. PATH 검색은 없다. bwrap 기본값은 `/usr/bin/bwrap`.
- 첫 사용 전 `Sandbox::self_test`가 격리를 증명한다: `/out`만 호스트에 쓰이고, `/in`·`/usr`는 읽기 전용, 호스트 홈은 보이지 않고, 임시 루트는 호스트에 새지 않으며, 네트워크 장치는 `lo`뿐이고, 환경 변수는 지워져 있다. 하나라도 어긋나거나 bwrap이 없으면 `RENDERER_UNAVAILABLE(sandbox_unverified)`이고 렌더러는 실행하지 않는다.
- rhwp 사본과 revision 고정 HWPX 스냅샷을 임시 `in/`에 쓰고 읽기 전용으로 마운트한다. 실행한 사본의 SHA-256이 메타데이터의 `renderer.sha256`이다(`--version`도 같은 사본을 격리 안에서 실행).
- 프로세스 제어: 인자 배열, 60초(`Limits::renderer_timeout_secs`) 벽시계 상한과 kill, stdout 64 MiB·stderr 8 MiB 상한, `/out` 512 MiB·1만 항목 상한(실행 중 100 ms마다 확인), `CancelToken`으로 취소. 모두 `RENDERER_UNAVAILABLE`의 reason으로 구분한다: `timeout`, `cancelled`, `output_limit`, `render_failed`, `invalid_output`, `spawn_failed`, `renderer_missing`, `font_dir_unreadable`, `sandbox_unverified`, `renderer_not_configured`(실행기에서 어댑터 미설정).
- `/out`에서는 매니페스트에 적힌 경로만 읽는다. `/out/` 밖, `..`, 어떤 단계의 심볼릭 링크, 일반 파일이 아닌 것, 매니페스트 바이트 수와 다른 크기는 거절한다. render-tree 출력은 매니페스트가 없어 `dump-pages`의 쪽 수로 정한 `render_tree_NNN.json` 이름만 읽는다.

## 결과 모델

- `rendered`/`partial`/`failed`: 100쪽 초과(`PREVIEW_PAGE_LIMIT` 경고 진단), 안전 검사에서 빠진 쪽, 요청했지만 없는 쪽, 응답 크기 때문에 내용을 뺀 쪽이 있으면 partial. 반환할 쪽이 하나도 없으면 failed. 시작도 못 하거나 출력이 깨졌으면 상태가 아니라 오류로 돌려준다.
- coverage는 항상 `unknown`(미지원 요소 검출 수단이 없다). `nativeComparison`은 `not_checked`.
- `layoutRevision` = `lay-` + SHA-256(입력 해시, 렌더러 해시, 폰트 hash, 쪽 조건)의 앞 16자리. 별도 카운터가 아니다.
- 설계서 §10의 진단 중 hae-diag `Code`에 없는 것(LAYOUT_OVERFLOW 등 rhwp 배치 경고, SVG_UNSAFE, FONT_UNAVAILABLE, PAGE_NOT_RENDERED, PNG_FAILED, PAGE_CONTENT_OMITTED 등)은 코드 목록(31개, 규범 문서)을 늘리지 않고 `metadata.diagnostics`의 문자열 `code`로 낸다. 엔진 진단은 `PREVIEW_PAGE_LIMIT`와 `RENDERER_UNAVAILABLE`뿐이다. 총괄이 코드 목록에 넣을지 정해 달라.
- 응답 4 MiB 한도 때문에 쪽 내용(PNG base64, 선택 SVG)은 인라인이다. `pages`(기본 `[1]`)에 요청한 쪽만 담고, 한도를 넘으면 해당 쪽은 `omitted: "response_limit"`으로 표시한다. 파일로 쓰는 경로(출력 루트)는 hae-project에 일반 쓰기 API가 없어 이번 범위에 넣지 않았다.

## 쪽 정보 조인 (`pages.rs`)

`spikes/s2_mapping/map_paths.py`를 Rust로 옮겼다(구역=spine 순서, 문단 서수, `emulate_controls` ci 규칙, `cellAddr`, 셀 안 그림의 문단 번호 생략). 조인 전 대조(쪽 수, 구역 번호 범위, 표 행·열, 개체 종류, 문단 텍스트 앞 8자, 우리 쪽에 없는 rhwp 주소)에서 하나라도 어긋나면 그 구역(쪽 수 불일치는 문서 전체)을 unavailable로 한다. 자기닫힘 `hp:p`가 있는 구역도 unavailable. 최상위 문단·표·셀·그림만 쪽을 얻고 나머지는 사유(`in-container`, `in-header` 등, `nested-paragraph`, `duplicate-address`, `not-on-any-page`, `unsupported-kind`)와 함께 unavailable이다. 쪽 번호는 1부터 세는 rhwp 물리 쪽 순서이며 모두 `source = "renderer-estimated"`.

실측(28구역 `research-school-plan-reference.hwpx`): 표 8, 셀 308, 최상위 문단 637, 그림 4(그룹 안 14는 unavailable) — 스파이크와 같다. `gyehoek-reference.hwpx`: 문단 194, 표 24, 셀 221, 그림 2 — 스파이크(6a70cb6d_p13)와 같다.

## 실행기 연결

`SessionExecutor::set_renderer(Arc<RhwpAdapter>)` 또는 `configure_renderer_from_env()`로 켠다. 켜지 않으면 `document.preview`는 이전처럼 `RENDERER_UNAVAILABLE`(reason `renderer_not_configured`)이다. 프리뷰는 읽기 전용이다: 문서 상태·revision·이력·요청 번호를 건드리지 않고, `expectedVersion`이 있으면 불일치 시 `VERSION_CONFLICT`. 결과에 `staleLayoutSections`(편집 뒤 줄 배치 캐시를 지운 구역)를 함께 낸다. CLI·JSON-lines·MCP 서버가 `configure_renderer_from_env()`를 부르도록 하는 연결은 해당 crate 소유자가 한다.


## 2026-10-16 독립 검토 이후 변경

위 기록은 최초 구현 시점의 동작이다. 현재 동작은 독립 반례 R1~R9와 다음 해결 기록을 기준으로 읽는다.

- `resumption-review/svg-png-fixes.md`: fail-closed SVG 검사와 내장 래스터의 헤더·개별/누적 픽셀·버퍼 한도.
- `resumption-review/adapter-budget-fixes.md`: 남은 세션 예산 전달, 폰트 페이로드 제한·불변 바이트, `prlimit` 주소 공간 제한, 생성 전 페이지 선택, 빈 prefix의 section unavailable, 감독되는 bwrap 버전 조회, 0바이트 크기 정확 대조, render-tree 목록 매니페스트.
- `resumption-review/preview-artifacts.md`: 출력 루트에 생성하는 PNG/SVG의 안전한 파일 공개.

실행기는 현재 문서·이력의 회계값, 직렬화된 스냅샷과 응답 조립 여유분을 제외한 예산을 어댑터에 넘긴다. PNG 실패를 성공으로 표시하지 않으며, 실제 JSON 및 MCP의 추가 이스케이프를 고려한다. 큰 내용은 삭제하지 않고 `pages[].png.path` 또는 `pages[].svgArtifact`로 전달한다. 출력 루트가 없는 내부 조립 호출에만 `omitted: response_limit` 대안이 남아 있다.

R7 수정 뒤 28구역 코퍼스의 section 15는 rhwp의 텍스트 prefix 증거가 비어 있어 unavailable이다. 현재 대응 건수는 문단 621·표 6·셀 290·그림 4이며, 이전 637·8·308은 최초 구현의 관찰값이다. 대응 건수를 유지하려고 검증을 생략하지 않는다.

OS 메모리 제한은 렌더러 자식의 프로세스별 `RLIMIT_AS`다. 호스트 resvg·파서의 보수적 회계를 전체 프로세스 RSS 상한 검증으로 간주하지 않는다. 임의 SVG의 엄격한 호스트 메모리 격리는 추가 worker가 필요한 한계다. 출력 디렉터리는 샘플링하므로 순간적인 디스크 초과도 하드 quota로 막는다고 주장하지 않는다.


## 2026-10-17 PNG 작업 프로세스 통합

이전 단락의 호스트 resvg 격리 과제는 `resumption-review/raster-worker.md`의 별도 작업 프로세스로 구현했다. 제품 프리뷰는 호스트에서 PNG 변환이나 폰트 DB 구축을 하지 않는다. 같은 빌드의 `hae-raster`를 읽기 전용으로 복사해 bwrap와 `prlimit` 아래 실행하고, 실제로 사용한 폰트 바이트를 숫자 파일명 스냅샷으로 전달한다. 부모는 결과 파일 목록·크기·PNG 기본 구조·픽셀 수·해시와 SVG/폰트 해시 대응을 대조한다. 누락·잘못된 출력·비정상 종료는 명시 실패이고 호스트 대체 실행은 없다.

어댑터는 요청한 PNG가 빠지면 SVG를 보존한 `partial`을 반환한다. 실행기는 PNG만 요청했는데 아무 내용도 전달할 수 없으면 `failed`로 표시한다. 메타데이터에 작업 파일 SHA-256과 폰트 스냅샷 해시, 작업 프로세스 `RLIMIT_AS` 범위를 기록한다. 이 한도는 프로세스별 가상 주소 공간이며 전체 엔진·자손·tmpfs·커널 메모리의 합산 RSS 한도가 아니다. 직접 라이브러리 API의 호스트 호출 가능성과 제품 프리뷰 경로의 필수 격리를 구분한다.


## 2026-10-19 도구 탐색·진단·Windows opt-in (0.4 기능 3호)

- **경로 결정**: `HAE_RHWP`·`HAE_BWRAP`·`HAE_FONT_DIR`·`HAE_RASTER`가 있으면 항상 그 값을 그대로 쓴다(존재를 검사해 다른 파일로 바꾸지 않는다). 없으면 `discovery.rs`가 실행 파일 옆 → `../bin` → 개발 트리(`spikes/vendor/rhwp-src/target/{release,debug}`, 작업 디렉터리와 실행 파일 위치에서 최대 4단계 위) → `PATH` 순서로 찾고, 받아들인 후보의 규칙(`source`)과 살펴본 후보 목록(`searched`)을 남긴다. `HAE_RENDERER_DISCOVERY=0`이면 탐색을 끄고 환경 변수만 쓴다.
- **격리 계약 불변**: bwrap·`prlimit`·자기 점검이 실패하면 여전히 실행하지 않는다. 탐색은 *어떤 경로를 쓸지*만 정한다. Linux에서 `HAE_ALLOW_UNSANDBOXED_PREVIEW`는 무시된다.
- **Windows opt-in**: 기본은 거절(`sandbox_unverified`)이다. `HAE_ALLOW_UNSANDBOXED_PREVIEW=1`일 때만 격리 없이 실행하고, 결과에 `SANDBOX_UNVERIFIED` 경고와 `metadata.sandbox{verified:false, enforcement[], jobObject{applied:false}}`를 남긴다. PNG는 제공하지 않는다(`PNG_UNAVAILABLE`, `partial`). 적용한 것/못 한 것과 그 이유는 [renderer-isolation-platforms.md](renderer-isolation-platforms.md)에 있다.
- **coverage는 계속 `unknown`**이다. rhwp `export-svg` JSON은 `format`·`pageCount`·`renderedCount`·`pages[].path/bytes`·`untrustedContent`(신뢰 플래그)·`overflowCellLines`만 보고하며 그리지 못한 요소의 개수·종류를 알려 주지 않는다. `render-tree` JSON은 배치된 결과이므로 누락을 역산할 수 없고, SVG를 다시 해석해 원본과 대조하는 방법은 검증된 적이 없다. 추측값으로 채우지 않고, 렌더러가 미지원 요소를 보고하기 전까지 `unknown`을 유지한다.
- **바뀐 시험**: `crates/hae-cli|crates/hae-mcp|crates/hae-jsonl/tests/renderer_env.rs`의 "렌더러 미설정" 시험은 이제 `HAE_RENDERER_DISCOVERY=0`을 명시해 결정적으로 만든다(저장소에 개발 트리 렌더러가 빌드되어 있으면 미설정 상태가 아니게 되므로). 진단 코드 목록의 새 문자열 코드는 `diagnostic-codes.md`를 따른다.

## 2026-11-08 R7 재검토: partialParagraph는 정책 면제가 아니라 증거 조건으로 연다

2026-11-07 layout-map 프로토타입 r1은 `partialParagraph`에 `textPreview`가 없다는 이유로
문단 접두 검사를 전부 건너뛰었다. 이것은 R7의 실패 시 닫힘 결정을 뒤집는 정책 변경이었고,
추적 공개 코퍼스의 `partialParagraph` 3건(`anchor_char_height` 문단 1·4,
`research-school-plan-reference` section 15 문단 9)은 실제 쪽 나눔이 아니라 **한 줄짜리
표 호스트**였다. `[0,1)/1` 타일링은 아무것도 증명하지 않는다. 그래서 r1의 면제는 폐기한다.

새 결정은 다음과 같다. R7은 기본적으로 그대로 실패 시 닫힘이며, `partialParagraph`는
다음 조건을 **모두** 만족할 때만 통과한다.

1. 렌더 트리의 같은 문단 `TextRun.text`를 쪽·줄 순서로 모두 이어 붙인 문자열이
   (공백 제거 후) 노드의 문단 텍스트와 정확히 같다.
2. 자동 번호가 붙는 문단은 `hh:paraPr/hh:heading type="NUMBER"`와 그 `idRef`의
   `hh:numbering/hh:paraHead` 서식(예: `^2)`)으로 설명되는 접두어만 허용한다.
   접미어·부분 문자열 검색이나 텍스트로 노드를 찾는 경로는 없다. 서식 해석이 안 되면 닫힌다.
3. (`document.layoutMap`에서) `dump-pages`의 조각 쪽 집합과 렌더 트리의 일관된
   `TextLine` 쪽 집합이 양방향으로 같다. 이 조건은 구역 가용성(`PageInfo`)이 아니라
   개별 노드의 지도 공개 여부를 결정한다.
4. (`document.layoutMap`에서) 모든 조각의 줄 범위가 `[0,total)`을 빈틈·겹침 없이 덮는다.

하나라도 어긋나면 기존과 같이 `text-prefix-mismatch`로 그 구역을 unavailable로 둔다.
`fullParagraph`의 기존 접두 검사는 바꾸지 않는다.

**측정 결과(2026-11-08, 설치된 rhwp v0.8.7 `e91cd25f…05a7`, Python 독립 재유도):**

- `anchor_char_height`: partial 2건 모두 `EQUAL`, 문단 8/8 유지.
- `research-school-plan-reference` section 15 문단 9: 렌더 텍스트 `2)` + 노드 텍스트,
  `hh:paraPr 198` → `hh:heading NUMBER idRef=13 level=1` → `hh:numbering 13` level 2
  `^2)`로 설명됨. 쪽 집합도 {16}으로 일치. 그래서 section 15가 **의도적으로** 열린다.
- 28구역 `pages_join` 기대값은 문단 637·표 8·셀 308·그림 4로 돌아간다. 이는 r1의
  면제로 우연히 얻은 값이 아니라, 위 증거를 통과한 결과다. 기존 `text-prefix-mismatch`
  기대를 지우는 것이 아니라 새 증거 조건과 함께 기록한다.
- `document.layoutMap`은 이보다 더 엄격하다. 렌더 증거가 없는 빈 문단 14개와 dump 배치가
  없는 문단 7개는 `unmapped`로 남기므로, 28구역에서 지도가 매핑하는 top-level 문단은
  637개가 아니라 623개다(렌더 증거가 없는 빈 문단 14개는 unmapped). `PageInfo.counts`(637)는 union 조인 집계이며 지도 완전성 주장이
  아니다. 이 차이는 `layoutMap`의 `unmappedGroups`와 `complete` 정의로 노출한다.
