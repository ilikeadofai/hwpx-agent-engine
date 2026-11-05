# 통합 웨이브 기록 — 수식 측정·쪽 나눔 플래그·네임스페이스·개체 벤치마크

날짜: 2026-10-19
브랜치: `wip/stage1-model-edit` (push·main 반영 없음)
기준 커밋: `05d08e0` (`fix: allocate paragraph styles lazily without ID overflow`)
작업 기록(로컬, gitignore): `spikes/work/perfection-20261019/`

## 1. 기능

1. **`equation.measure`** — 문서가 필요 없는 읽기 전용 조회. `equation.insert`와 같은
   HWP 문법 게이트를 통과한 `script`(와 선택 `baseUnit`, 기본 1000, `1..=1_000_000`)를
   합성 probe(수식 0개)에 대해 설정된 격리 rhwp로 측정해 렌더러 자연 상자
   `width`/`height`(HWPUNIT)와 `baseUnit`·`source`·렌더러 출처(버전, 바이너리/입력/출력
   SHA-256, commit, sandbox)·`nativeComparison=not_checked`를 돌려준다. 추정 fallback은
   없고 렌더러 미설정은 `RENDERER_UNAVAILABLE`(`renderer_not_configured`)이다. 문서·이력·
   스냅샷을 바꾸지 않으며 메모리는 남은 세션 예산으로 제한한다. `equation.insert`의
   명시 치수 인자는 그대로 권위다.
2. **`paragraph.format` 쪽 나눔 플래그** — `keepWithNext`·`keepLines`·`widowOrphan`·
   `pageBreakBefore` 선택 flat boolean. 기존 `hh:breakSetting` 동명 속성의 값 span만
   `1`/`0`으로 바꾸고, 요소·속성이 없으면 합성하지 않고 `UNSUPPORTED`(`paraPr_shape`)로
   거절한다. 재사용/단일 복제/`itemCnt`/체크된 ID 할당 경계는 기존과 같고, 중복 정의
   판정은 검증기·`char_format`과 같은 lexical 규칙으로 맞췄다. 발견(discovery)은
   정렬/줄간격/플래그 중 하나라도 편집 가능하면 `paragraph.format`을 available로
   광고하며, 지원 밖 개별 요청은 실행 시 fail-closed다.
3. **삽입 네임스페이스 수정** — `paragraph.insert`의 새 글자 요소 QName을 복제한 run의
   QName에서 파생(`hp:run`→`hp:t`, `hpx:run`→`hpx:t`, bare run→`t`). `table.insert`는
   문단 prefix 선언이 없는 기본 네임스페이스 구역에서 새 표 root에 대상 문단의
   네이티브(2011/2016) URI를 값으로 하는 지역 `xmlns:hp`를 선언한다. prefix가 있는
   문서는 바이트 그대로다.
4. **`scripts/benchmark_object_batch.py`** — 설치 릴리스 바이너리로 개체 일괄 삽입
   시나리오(이미지/혼합, 0·1·6·24)를 한 번의 호출로 측정·검증하는 독립 하네스.
   출처 manifest·출력 바이트 상한·재열기·리비전 검증을 강제한다. **속도 개선 주장 없음**
   (단일 호스트·단일 실행 wall 시간이며 batch 삽입만의 시간이 아니다).

설계 계약은 0.3 설계서 §3(paragraph.format)과 §11(0.4 추가 계약)에 추가했고,
`docs/decisions/document-paragraph-creation-design.md`·`new-node-table-notes.md`의
네임스페이스 절을 현재 동작에 맞게 고쳤다.

## 2. 게이트

### 2026-10-19 로그 회수 결과 (2026-11-05 확인)

아래는 당시 저장된 로그의 결과다. 이번 재개 시점에 Rust 전체 게이트를 다시 실행한
결과가 아니며, 로그에는 소스 고정 receipt와 프로세스 종료 코드가 별도로 남아 있지 않아
현재 HEAD의 최종 승인 증거로 대체하지 않는다.

| 항목 | 저장된 결과 | 근거 |
|---|---|---|
| 렌더러 포함 `scripts/check.sh` | Rust 1,033 통과, 실패 0. 이 중 실제 렌더러 명시 실행 15개 | `check-renderer.log`의 120개 test result와 마지막 renderer 통과 표시 |
| 렌더러 없는 `scripts/check.sh` | Rust 1,018 통과, 실패 0, ignored 15 | `check-renderer-free.log`의 105개 test result와 마지막 SKIPPED 표시 |
| 실제 MCP 평가 | 146/146 통과, `status=passed`, `failure=null` | `e2e-integration-20261019/summary.json`, 시작 2026-10-19 17:26:35 +0900 |

경로는 모두 `spikes/work/perfection-20261019/` 아래다. 두 Rust 로그 모두 `error:` 및
`FAILED` 행은 없었다. MCP 엔진 바이너리 SHA-256은
`06a70f9845d4d5cda9a8f0229851b70b3fe7cc4166bfb65c381b84a0494b580e`다.
MCP 146개는 기존 평가 시나리오 범위이며 새 기능의 모든 조합을 검증했다는 뜻은 아니다.

### 2026-11-05 새로 실행한 Python 회귀 시험

기능 소스 HEAD: `c5d3b8e5ea5417cafbade8a72bb8601586e8e2f3`. 작업 트리에는
기록 문서·CHANGELOG·검사 스크립트·벤치마크 마무리 변경이 있었다.

- `python3 -m unittest discover -s scripts/tests`: 71개 통과, 종료 0.
- `python3 -m unittest discover -s tests/oracle`: 153개 통과, 종료 0.

벤치마크 r2 수정은 별도 모델의 재검토 대상으로 유지한다. 소스 고정 Rust 전체 게이트,
새 기능 MCP 조합 시험, 릴리스 설치 및 브랜치 게시 완료는 아직 이 기록으로 주장하지 않는다.

## 3. 미검증·비주장

- **Windows 한컴오피스** 열기·저장·재열기·재조판은 이번 웨이브에서 검증하지 않았다.
- `equation.measure`는 rhwp **v0.8.7 pin** 기준 렌더러 일치값이며 한컴 수식 조판과
  같다는 보장이 아니다(`nativeComparison=not_checked`). 렌더러 pin을 올리면 CLI JSON
  필드·`font="HYhwpEQ"`·`intrinsic_size_hwp` 동일성·`hp:sz` 추출을 재검증해야 한다.
- rhwp 0.8.7은 쪽 나눔 플래그 중 `pageBreakBefore`만 조판에 반영한다. `keepWithNext`·
  `keepLines`·`widowOrphan`의 실제 쪽 묶임(그림-캡션 그룹)은 XML 플래그 저장만으로
  증명되지 않으며 미검증이다.
- 네임스페이스 수정은 합성 픽스처 시험 범위다. 실제 보고서 문서의 구역 네임스페이스
  형태는 확인하지 않았다.
- 벤치마크 wall 수치는 단일 호스트·단일 실행·호출 전체 시간이고 설치 바이너리
  `6c332ea` 기준이며 HEAD와 같지 않다. 개체 삽입만의 시간이나 개선 폭을 주장하지 않는다.
- Python 오라클(`tests/oracle`)은 `paragraph.format` 플래그를 다루지만
  `equation.measure`·네임스페이스 삽입은 Rust 시험(hae-edit/hae-verify) 범위다.
  `equation.measure`의 독립 Python 오라클은 아직 없다.
- `equation.measure`는 문서를 바꾸지 않으므로 `hae-verify`의 편집 검증 대상이 아니다.
  결과를 소비하는 `equation.insert`가 기존 수식 검증 경로를 그대로 통과한다.
- 실제 사용자 문서(`spikes/work/stage4-e2e/inputs`)는 로컬 시험에만 썼고 저장소에
  복사하지 않았다.


### 2026-11-05 벤치마크 재검토와 수정

Gemini Argon 재검토 위임은 `Endpoint is unavailable`로 실패했다. 모델의 검토 승인으로
간주하지 않고 부모 에이전트가 직접 코드와 실행 결과를 확인했다.

- 기존의 인자 거절·출력 바이트 상한·manifest 해시 확인·리비전/재열기 검사는 유지했다.
- 추가 결함 1: leader가 종료했지만 자식이 파이프를 상속하면 `--timeout 0.2`에도
  약 10.05초 기다리고 자식이 살아남았다. 실패 시험을 먼저 확인한 뒤 nonblocking
  pipe I/O로 바꿔 EOF까지 deadline을 적용하고, 종료한 leader의 프로세스 그룹도 정리했다.
- 추가 결함 2: 상대 경로 실행파일은 manifest 확인 후 작업 디렉터리가 바뀌면
  `FileNotFoundError`를 냈다. 실패 시험을 먼저 확인하고 출처 검사에서 해결한 절대 경로로
  실행하도록 수정했다. 실행 중 사용자 symlink 재지정에도 원래 해결한 경로를 유지한다.
- `release`는 receipt의 선언값이며 독립적인 빌드 증명은 아니라는 설명을 명확히 했다.
- 하네스에는 Undo 명령이 없으므로 CHANGELOG와 이 문서의 Undo 검증 주장을 제거했다.
- 수정 후 `python3 -m unittest discover -s scripts/tests`: 73개 통과, 종료 0.
  이 중 벤치마크 하네스 시험은 기존 38개에 새 회귀 2개를 더한 40개다.
- `python3 -m unittest discover -s tests/oracle`: 153개 통과.
- 실제 설치 CLI 재실행: `python3 scripts/benchmark_object_batch.py --binary
  /home/mattc/.local/bin/hae --output-dir spikes/work/perfection-20261105/batch-review-r3
  --counts 1,6,24` — 8/8 시나리오, 588개 검사항목, consistency 1/1, 종료 0.
  설치 바이너리는 여전히 `6c332ea` 릴리스이며 실행 전후 해시는 일치했다.
  이 측정은 현재 기능 HEAD의 속도 측정이나 개선 증거가 아니다.

현재 재검토는 다른 모델의 독립 승인과 구분한다. Rust 전체 게이트·새 기능 실제 MCP
조합 시험·설치 릴리스 갱신·브랜치 push는 후속 검증 단계다.


### 2026-11-05 고정 소스 전체 게이트와 실제 MCP 결과

검증 커밋 `37e6dff825a4530e2826cefd7446d55cba781b0d`에서
`bash scripts/check.sh`가 종료 0으로 완료되었다. 실행 전후 커밋은 같고 작업 트리는
깨끗했다. 소스 고정 receipt·로그 해시·종료 코드를
`spikes/work/perfection-20261105/gate-37e6dff/`에 보관했다.

- fmt 및 Clippy(`-D warnings`) 통과.
- Rust 통과 1,033개, 실패 0. workspace 1,018개와 명시적 실제 렌더러 15개를 합한 수다.
- 검사 스크립트의 Python 시험 73개 통과. 독립 Python 오라클은 별도 실행 153개 통과.
- 실제 stdio MCP 기존 평가 146/146 통과(`existing-mcp/summary.json`).
- 새 기능 실제 stdio MCP 평가 47/47 통과(`feature-mcp/summary.json`): 66개 도구 발견,
  문서 없는 수식 측정, typed 인자 거절, 측정의 문서·이력 불변성, 측정 상자로 삽입한
  분수의 SVG 글자 표시와 가로 배율, 문단 플래그 dry-run·복제·정확한 Undo/Redo·재열기.
- 실제 MCP 바이너리 SHA-256:
  `ffe432f73a6e1b521b1a23b57c8ae08c1b8d5e2dd948364aa5fca28f90f57981`.

별도 디스크 캐시 `/home/mattc/.cache/hwpx-perfection-20261105/`에서 Cargo jobs=3,
`CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`,
`CARGO_PROFILE_TEST_OPT_LEVEL=1`로 실행했다. 테스트 최적화를 적용했으며 명시적으로
오버플로 검사나 debug assertion을 끄지는 않았다. 빌드와 전체 실행은 1,818.502초였다.

이 결과는 위 커밋의 Linux/설정된 rhwp 검증이다. PR #9 head `4d235d08`은 별도 소스이므로
이 수치로 해당 PR을 승인하거나 Windows 한글 호환성을 주장하지 않는다. 깨끗한 clone의
기본 CI에는 저장소 밖 로컬 fixture 의존성(#7)이 남아 있으므로, 이번 로컬 게이트 통과와
원격 CI 재현성도 구분한다. 기존 설치 릴리스는 이 기록 시점에 아직 `6c332ea`다.


### 2026-11-05 릴리스 설치 활성화

소스 `d71e710bfd18ca1ccf02c6fb18357b126cb2debd`의 릴리스 빌드가 종료 0으로 끝났다
(170.846초). 검증 소스 `37e6dff`와의 차이는 이 기록 문서뿐이며 실행 코드는 동일하다.
실행 전후 소스와 작업 트리를 확인한 `release-d71e710/build-receipt.json`을 남겼다.

새 런타임은 `/home/mattc/.local/lib/hwpx-agent-engine/20261105-d71e710b-runtime/bin`이다.
CLI·JSONL·MCP·PNG 작업자·rhwp 및 폰트 3개를 별도 폴더로 복사하고 8개 파일의 해시를
원본과 대조했다. 실행 링크를 바꾸기 전에 다음 검증을 수행했다.

- 모든 HAE_* 환경 변수를 제거한 `/tmp` 실행: doctor, CLI 22단계, 앱 폰트 및 렌더러
  탐색, 측정 상자 사용 수식 삽입, 문단 플래그, 실제 SVG/PNG, 표 삭제 Undo 및 프로젝트
  재열기의 바이트 일치. 런타임 검사 27개 통과.
- 같은 릴리스의 실제 MCP 새 기능 47/47, 기존 평가146/146 통과.
- Inspector2.11.0 strict tools/list 종료0, 도구66개. 최초 npx offline 시도는 npm 캐시에
  의존성이 없어 ENOTCACHED로 도구 실행 전 실패했다. 이 실패 기록을 보존하고, 이미
  설치된 같은2.11.0 패키지 launcher로 직접 재실행해 strict 관문을 통과했다.

검증 후 `~/.local/bin/{hae,hae-jsonl,hae-mcp,hae-raster,rhwp}` 링크를 새 폴더로 갱신했다.
이전 버전은 보관했고 기존 서버 프로세스를 종료하지 않았다. 활성 경로를 통해 다시
환경 변수 없는 doctor/command.list를 실행해 새 폴더의 폰트·렌더러와66개 명령을 확인했다.
근거는 `release-d71e710/validation-summary.json`, `post-activation.json`, 설치 manifest다.
네이티브 Windows 한글 조판 검증이나 PR#9 병합을 수행했다는 뜻은 아니다.
