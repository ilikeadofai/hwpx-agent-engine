# 시험 실행과 자료 경계

기본 시험은 저장소에 포함된 공개·합성 자료만 사용한다. `spikes/work`와
`spikes/vendor`는 기본 시험에 필요한 입력이 아니며, 해당 디렉터리가 없는
체크아웃에서도 실행할 수 있어야 한다. 사용자 문서를 시험 픽스처로 복사하지 않는다.

## Linux 기본 검증

Rust 버전은 `rust-toolchain.toml`을 따른다. Python 3와 bubblewrap이 필요하며,
시험 프로세스가 사용자 네임스페이스를 만들 수 있어야 한다. 빌드·임시 파일은
충분한 공간이 있는 디스크 경로에 둔다.

```sh
mkdir -p "$HOME/.cache/hae-tests/tmp"
export CARGO_TARGET_DIR="$HOME/.cache/hae-tests/target"
export TMPDIR="$HOME/.cache/hae-tests/tmp"
HAE_RHWP=/nonexistent/rhwp bash scripts/check.sh
python3 -m unittest discover -s tests/oracle
```

`scripts/check.sh`는 fmt, Clippy, raster 작업자 빌드, Python 스크립트 시험,
Rust 워크스페이스 시험을 실행한다. 위 명령은 렌더러 없는 실행이며 실제 rhwp
시험 18개를 실행하지 않는다. `HAE_RHWP`를 생략하면 로컬 vendor 렌더러를 찾을
수 있으므로, 렌더러 없는 검증에서는 존재하지 않는 경로를 명시한다.

실제 렌더링 검증은 실행 가능한 rhwp 경로를 `HAE_RHWP`에 지정하고 같은 스크립트를
실행한다. 글꼴·격리 환경도 준비되어야 한다. 이 결과가 Windows 한컴오피스의
열기·저장·재조판 호환성을 입증하지는 않는다.

## 공개 자료의 기본 편집 검사

`hae-exec`의 `editable_public` 시험은 `tests/fixtures/editing/*.hwpx` 전체와
`tests/fixtures/paragraph/paragraphs.hwpx`를 순회한다. 광고된 텍스트 범위의
정확한 dry run, 내보내기 원본 바이트 보존, 버전 0과 빈 이력을 검사한다.
광고되지 않은 범위의 거절과 빈 문단·문단 서식 dry run, 원본 파일의 바이트도 검사한다.
fixture 목록이 바뀌면 시험의 명시적 목록도 검토해야 한다. 실제 편집·Undo와
독립 검증기는 다른 기본 회귀 시험에서 다루며, dry run만으로 이를 대체하지 않는다.

```sh
cargo test -p hae-exec --test editable_public -- --nocapture
```

## 무작위 편집과 망가진 입력

`random_sequences`는 공개 자료와 시험이 지어낸 문서를 무작위로 편집한다. 시드가 같으면 같은 순서로 편집한다.
요청마다 다음을 확인한다: 알린 명령이 까닭 없이 거절되지 않음, `dryRun`과 실제 결과가 같음, 거절이 문서를 바꾸지 않음,
내보낸 파일을 다시 열면 같은 노드가 나옴, `document.validate`의 새 오류가 없음. 끝에는 Undo·Redo의 바이트와
프로젝트를 다시 연 뒤의 `nodeId`를 확인한다.

알린 명령의 거절은 이렇게 본다.

- 문서에 적힌 기본 형태의 요청은 거절되면 실패다. 예외는 `table.insertRow`의 `no_simple_template_line` 하나다.
- 다른 인자를 쓴 요청과 배치 단계는 명령별 목록(`expected_refusal`)에 있는 사유로만 거절될 수 있다.
  `paragraph.format`, 열 추가, 행·열 삭제, `cell.merge`, `cellMargin`, `form.fill`이 여기에 든다.
  배치 단계는 앞 단계 때문에 생기는 사유(`expected_after_a_step`)도 허용한다.
- 조회가 알리지 않는 명령은 거절 사유를 보지 않는다: `text.format`, `text.replaceAll`, `paragraph.setStyle`,
  `image.fit`, `equation.setProperties`, `header.setText`, `section.setPage`, `section.setPageNumbering`,
  `section.setVisibility`. 거절이 문서를 바꾸지 않는지는 이 명령도 확인한다.

알려진 한계: CDATA를 덮는 `text.replace` 범위는 조회가 알리지 않지만, 편집기가 아니라 검증기가 막아서
`VERIFY_FAILED`가 나온다. 문서는 바뀌지 않는다. 배치에서 앞 단계가 글자를 밀어 이렇게 되는 경우만 시험이 넘긴다.

`hostile_inputs`는 망가진 ZIP·XML, 아무 JSON 인자, 작은 파일로 큰 비용을 노리는 문서를 넣는다.
진단이 돌아와야 하고, 패닉이나 끝나지 않는 요청이 없어야 한다. 요청 하나의 한도는 20초다. 이 한도는
거의 끝나지 않는 요청만 잡는다. 비용이 너무 빨리 느는지는 `cost_grows_with_the_size_of_the_file`이 본다.
같은 요청을 크기 n과 4n인 문서에 보내고, 시간이 9배 넘게 늘면 실패한다. 큰 쪽이 120ms 이하인 요청은
재기에 너무 짧아서 보지 않는다. 명령마다 가장 짧은 인자 하나만 잰다.

기본 실행은 적은 수의 고정 시드만 쓴다. 오래 찾을 때는 환경변수를 준다.

```sh
HAE_RANDOM_SEEDS=1000 HAE_RANDOM_SECONDS=500 HAE_RANDOM_STATS=1 \
  cargo test -p hae-exec --test random_sequences -- --nocapture
HAE_RANDOM_SEEDS=5000 HAE_RANDOM_SECONDS=300 \
  cargo test -p hae-exec --test hostile_inputs -- --nocapture
```

| 환경변수 | 뜻 |
|---|---|
| `HAE_RANDOM_SEEDS` | 시드 개수. 주면 `hostile_inputs`의 큰 문서도 다섯 배로 커진다 |
| `HAE_RANDOM_FIRST` | 첫 시드 |
| `HAE_RANDOM_SECONDS` | 이 시간이 지나면 새 시드를 시작하지 않는다 |
| `HAE_RANDOM_DOC` | 이름에 이 글자가 든 문서만 쓴다(`random_sequences`) |
| `HAE_RANDOM_DUMP` | 실패한 요청 직전의 문서를 이 폴더에 남긴다 |
| `HAE_RANDOM_STATS` | 명령별 적용·거절 횟수를 출력한다(`random_sequences`) |

실패하면 문서 이름, 시드, 요청이 나온다. 원인을 고친 뒤 한 요청으로 줄여 `review_regressions`에 남긴다.

## 비공개 로컬 자료의 선택 실행

로컬 자료에 의존하는 시험 19개는 기본 실행에서 `ignored`로 표시된다.
이 중 두 개는 사람이 읽는 진단 출력이며 기능 검증 개수로 세지 않는다.
`--ignored`로 명시적으로 실행했을 때 환경변수·입력 파일이 없거나 입력 디렉터리가
비어 있으면 실패한다. 자료 누락을 성공으로 처리하지 않는다.

| 대상 | 필요한 환경변수 |
|---|---|
| `annotations`, `readonly_queries`의 로컬 시험 | `HAE_LOCAL_DOCUMENTS_DIR` (`04_complex.hwpx` 포함) |
| `editable_documents`의 문서 순회, `replace_all_local` | `HAE_LOCAL_DOCUMENTS_DIR` (HWPX 입력 디렉터리) |
| `editable_documents`의 기록된 stage4 재시도 | `HAE_LOCAL_STAGE4_DIR` (`inputs/`, `runs/`와 원래 기록 포함) |
| `tables`의 로컬 표 시험 | `HAE_LOCAL_TABLE_DOCUMENT` (개별 HWPX 파일) |

`HAE_EDITABLE_INPUT_DIR`는 `HAE_LOCAL_DOCUMENTS_DIR`가 설정되지 않았을 때만
쓰는 호환 이름이다. 경로는 제품 정책에 맞는 절대 경로를 직접 지정한다.
시험 도우미는 사용자가 준 경로를 정규화하거나 Windows verbatim 접두사를 제거하지 않는다.

```sh
# 아래 경로를 실제 로컬 입력 디렉터리로 바꾼다.
export HAE_LOCAL_DOCUMENTS_DIR=/absolute/path/to/local-inputs
cargo test -p hae-exec --test annotations --test readonly_queries -- --ignored
cargo test -p hae-exec --test replace_all_local -- --ignored

# stage4 기록이 없는 경우에는 문서 순회 시험 두 개를 각각 선택한다.
cargo test -p hae-exec --test editable_documents \
  local_documents_advertised_spans_match_real_dry_runs -- --ignored --exact
cargo test -p hae-exec --test editable_documents \
  v02_all_local_control_paragraphs_empty_paragraphs_and_complex_cells_undo_exactly \
  -- --ignored --exact
```

진단 출력에는 실제 문서 내용이 포함될 수 있다. 로컬 로그와 문서를 Git에 추가하지 않는다.

## Windows와 Python 실행 파일

Windows CI는 `cargo test --workspace`로 전체 시험을 실제 Windows(MSVC)에서 실행한다.
bubblewrap, POSIX 권한, 심볼릭 링크가 필요한 시험은 시험 코드에서 Unix로 한정했으므로
Windows에서는 컴파일되지 않는다. 미리보기 격리와 PNG 변환이 여기에 해당한다.
한컴오피스 검증은 별도이며 이 범위의 성공으로 간주하지 않는다.
Linux에서 Windows GNU 타깃으로 확인한 결과 역시 MSVC나 네이티브 실행 결과가 아니다.

테스트용 경로 변환은 시험이 만든 임시 디렉터리와 공개 fixture 루트에만 적용한다.
제품의 UNC·device·verbatim 경로 거절 정책은 그대로 검사한다.

Python 오라클의 Rust 실행 도우미는 `-X utf8`을 명시해 격리 모드에서도 한글 출력의 UTF-8을 유지한다.
Python 오라클을 실행하는 Rust 시험은 `HAE_PYTHON`이 있으면 해당 값 전체를 하나의
실행 파일 경로로 사용한다. 옵션 문자열을 넣지 않는다. 이 값이 잘못되면 다른 Python으로
대체하지 않고 실패한다. 설정이 없으면 `python3`, `python`, Windows의 `py -3` 순으로
Python 3 실행 여부를 확인한다. 호출 시 `-I` 격리는 유지한다.
