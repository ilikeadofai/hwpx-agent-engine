# 호환 약속 (1.0부터)

1.0부터 지키는 약속이다. 0.x에서는 미리 맞춰 두는 기준이다.
기계가 읽는 계약은 [`crates/hae-exec/tests/contract/v1.json`](../crates/hae-exec/tests/contract/v1.json)에 있다.
코드가 이 파일과 달라지면 시험이 실패한다.

## 1. 약속하는 것

| 대상 | 범위 |
|---|---|
| 명령 | 이름, CLI 별칭(`cliName`), MCP 도구 이름, 전제 조건(문서·`expectedVersion`·`dryRun`), 힌트(`annotations`) |
| 입력 | 이름, 타입, 필수 여부, 기본값, 고를 수 있는 값, 범위 |
| 결과 | `command.describe`의 `outputSchema`에 적힌 필드의 이름, 타입, 뜻, 항상 오는지 여부 |
| 진단 | `code`, `severity`, `stage`, 계약 파일에 있는 `reason` |
| JSON-lines | hello 줄, 요청·응답 봉투의 필드. `schemaVersion`은 1 |
| MCP | 도구 결과의 `structuredContent`(응답 봉투와 같음), `_meta`의 이름, `documentId`·`expectedVersion`·`dryRun` 인자 |
| 프로젝트 파일 | 이전 버전이 저장한 `.hwpwork`를 새 버전이 연다. 같은 `nodeId`와 `revision`으로 이어진다 |
| 실행 파일 | 옵션 이름, `HAE_*` 환경 변수, `hae`의 종료 코드(0 성공, 1 명령 거절, 2 입력 오류) |

환경 변수는 `HAE_RHWP`, `HAE_BWRAP`, `HAE_FONT_DIR`, `HAE_RASTER`, `HAE_RENDERER_DISCOVERY`,
`HAE_ALLOW_UNSANDBOXED_PREVIEW`다.

기본값은 입력 스키마의 `default`다. `default`가 `null`이거나 없으면 "주지 않음"이라는 뜻이다.
다른 입력에 따라 달라지는 기본값은 설명과 안내서에만 있다. 이것도 약속하지만 계약 파일은 잡지 못한다.

- `element.query`의 `limit`: `includeText`가 있으면 100, 없으면 전부.
- `document.layoutMap`의 `kinds`: `nodeIds`가 있으면 전부, 없으면 `paragraph`.
- `section.*`의 `sectionIndex`: `scope`가 없으면 0.
- `field.setText`의 `occurrence`: 맞는 필드가 하나면 0, 여럿이면 반드시 준다.
- `table.insert`의 `headerBold`: 굵게 하지 않는다. 값을 주려면 `headerRows`가 필요하다.
- `project.save`의 `path`: 이미 연결된 프로젝트 파일.

## 2. 약속하지 않는 것

- `message`, 명령 설명, `--help`, MCP `instructions`의 문장. 프로그램은 `code`와 `reason`으로 판단한다.
- 미리보기 그림과 레이아웃 지도의 내용. `metadata`, `identity`, `sections`, `notes`와 매핑되지 않은 이유도
  포함한다. 렌더러에 따라 달라진다.
- MCP `tools/list`의 `outputSchema`가 얼마나 자세한지. 크기를 줄이려고 설명과 일부 안쪽 모양을 뺀 사본이다.
  전체는 `command_describe`가 준다.
- `nodeId`, `documentId`, `layoutId`, 커서 값의 모양. 받은 값을 그대로 돌려준다.
- 문서화하지 않은 순서.
- `intents[]`에서 스키마에 이름이 없는 필드. 결과의 `path` 배열은 XML 안의 위치일 뿐 안정된 주소가 아니다.
- `detail` 안의 필드. 단, 안내서나 도구 설명에 적힌 것은 지킨다.
- `VERIFY_FAILED`의 `reason`. 엔진 결함을 알리는 값이다.
- 스키마에 없지만 지금은 받아 주는 입력. 예: 대소문자를 섞은 `kind`.
- 한도(크기, 개수, 시간)의 정확한 값. 늘어날 수 있다.
- Rust 크레이트 API. `hae-verify`의 타입도 포함한다.
- 편집 결과의 바이트. 다만 고치지 않은 부분의 보존과 정확한 Undo는 제품의 기본 약속이다.

## 3. 바꾸는 규칙

**마이너 버전에서 할 수 있는 것(추가)**

- 새 명령, 새 선택 입력, 새 결과 필드, 새 진단 코드와 사유.
- 입력의 범위를 넓히거나 고를 수 있는 값을 늘리는 것.
- 결과에 새 값이 생기는 것.

**메이저 버전에서만 할 수 있는 것(파괴)**

- 이름을 지우거나 바꾸는 것.
- 타입, 뜻, 기본값을 바꾸는 것.
- 새 필수 입력을 더하거나, 받던 입력을 거절하는 것.
- 항상 오던 결과 필드를 빼거나 `null`로 만드는 것.

문서를 망가뜨리는 결함은 예외다. 잘못된 결과를 내던 요청은 패치 버전에서도 거절할 수 있다.
이때 CHANGELOG의 "수정"에 적는다.

**클라이언트가 할 일**

- 모르는 결과 필드, 코드, 사유, 값은 무시하거나 일반 실패로 처리한다.
- 명령 목록은 `command.list`나 `tools/list`에서 읽는다.

## 4. 없애는 절차

1. 새 방법을 마이너 버전에 먼저 넣는다. 옛 방법도 그대로 동작한다.
2. CHANGELOG의 "폐기 예정"과 명령 설명에 대신 쓸 방법을 적는다.
3. 다음 메이저 버전에서만 지운다. 그 전에 폐기 예정으로 배포한 마이너 버전이 적어도 하나 있어야 한다.

## 5. 버전 번호

엔진, 명령 레지스트리, 봉투, 프로젝트 파일의 버전은 서로 다르다.
1.0에서 각각 어떻게 움직이는지는 [버전 정책 §5](decisions/versioning.md)에 있다.

## 6. 계약 시험

```bash
cargo test -p hae-exec --test contract
```

- **추가**가 있으면 "계약이 늘었다"며 실패한다. 의도한 것이면 `HAE_UPDATE_CONTRACT=additive`로 다시 만든다.
- **파괴**가 있으면 무엇이 깨졌는지 적고 실패한다. `additive`로는 덮어쓸 수 없다. 메이저 버전에서만
  `HAE_UPDATE_CONTRACT=major`를 쓴다.
- 같은지 확실하지 않은 변경은 파괴로 본다.
- 명령을 실제로 실행해 결과가 스키마와 맞는지도 본다. 스키마에 없는 필드가 나와도 실패한다.
- 0.3.0이 저장한 프로젝트 파일을 연다([출처](../tests/fixtures/projects/v0.3.0.provenance.json)).

`reason`은 코드에서 문자열로 전달되어 자동으로 모두 모을 수 없다. 시험은 목록에 있는 사유가 소스에서
사라지는 것, `with_reason("...")`에 바로 쓴 새 사유, 렌더러 실행 사유(`RunError::REASONS`), 안내서와 도구
설명에 적었는데 목록에 없는 사유를 잡는다. 다른 함수로 전달하고 문서에도 적지 않은 새 사유는 `v1.json`에
직접 넣어야 한다.

## 7. 알고 있는 불일치

지금 고치면 쓰던 요청이 깨지거나, 나중에 추가만으로 풀 수 있어서 그대로 두었다.

| 내용 | 권고 |
|---|---|
| `supportedInStage1`은 개발 단계 기록이다 | 쓰지 않는다. `available`을 본다. 1.0에서 지울지 정한다 |
| JSON-lines에서 일부 조회는 봉투의 `expectedVersion`을 확인하지 않는다(`element.get`, `table.get` 등) | 1.0 전에 모두 확인하도록 맞출지 정한다. 1.0 뒤에는 파괴 변경이다 |
| `INVALID_REQUEST`와 `INVALID_ARGUMENT`의 경계가 명령마다 다르다 | 둘 다 "입력을 고쳐 다시 보낸다"로 처리한다 |
| `image.insert`는 `path`, `image.replace`는 `imagePath` | 마이너에서 `path`도 받게 한다 |
| `fieldid`(필드·링크·책갈피)와 `fieldId`(메모) | 마이너에서 `fieldId`를 함께 준다 |
| 목록 이름이 `items`, `matches`, `links`, `fields` 등으로 다르다 | 그대로 둔다 |
| 전체 수가 `total`, `markCount`이거나 없다(`document.inspect`, `field.list`, `equation.list`) | 마이너에서 `total`을 더한다 |
| `section.list`와 `note.list`는 마지막 쪽에서 `nextCursor`를 빼고, 나머지는 `null`을 준다 | 없음과 `null`을 같게 본다 |
| 쪽 크기 `limit`이 범위를 넘으면 어떤 명령은 맞추고 어떤 명령은 거절한다 | 스키마 범위 안의 값을 쓴다 |
| 사유 이름의 표기가 섞여 있다(`paraPr_shape`, `charPr_shape`) | 그대로 둔다. 철자를 바꾸는 것은 파괴 변경이다 |
| 사유 `equation_insert`는 명령 이름과 같아 원인을 알려 주지 않는다 | 마이너에서 새 사유로 나누지 않는다. 메시지를 본다 |
