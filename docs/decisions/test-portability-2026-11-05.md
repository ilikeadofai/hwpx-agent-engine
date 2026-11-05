# 시험 자료 분리와 Windows 이식성 검증 (2026-11-05)

검증한 커밋은 `198a47ef4c78188fd5459005c8881d31b95c87cb`이며
`wip/stage1-model-edit`에 게시했다. 관련 커밋은 `06eccbc`(공통 경로·프로세스
도우미), `d041944`(로컬 자료 선택 실행·공개 대체 시험), `198a47e`(독립 검토
후속 수정)다. 제품 Rust 소스와 `Cargo.toml`·`Cargo.lock`의 바이트는
`37e6dff825a4530e2826cefd7446d55cba781b0d`와 같다.

## 변경한 동작

- 로컬 문서가 필요한 시험 19개를 명시적 `#[ignore]` 대상으로 바꿨다. 두 개는
  사람이 읽는 진단 출력이다. `--ignored`로 실행하면 환경변수·입력 파일 누락이나
  빈 입력 디렉터리가 실패하며 기본 입력 경로로 `spikes/work`를 읽지 않는다.
- 기본 시험에는 합성 통계·범위·각주·미주·메모 답글, 공개 구역 설정, 조회 후
  바이트 보존 시험을 추가했다. 공개 편집 순회는 HWPX 23개·문단 91개에서 광고 범위
  123개, 제외 범위 138개, 빈 문단 1개, 문단 서식 dry run 89개를 검사했다.
  제외 범위 중 20개는 독립 저장 검증기의 명시적 `unsupported_verification`
  거절이었다. 다른 검증 실패는 이 거절로 받아들이지 않는다.
- Windows의 테스트용 정규 경로만 verbatim drive 형식에서 plain drive 형식으로
  변환한다. 공개 fixture는 구성요소마다 연결해 `/`가 남지 않게 한다. 사용자가
  지정한 로컬 문서 경로는 제품에 그대로 넘긴다.
- 프로세스 시험은 Windows `.exe` 접미사와 명시적 입력·출력 루트를 사용한다.
  Python 선택은 `HAE_PYTHON`을 우선하고, 설정이 없을 때만 `python3`·`python`·
  Windows의 `py -3`을 찾는다. `-I` 격리와 명시적 `-X utf8`을 함께 사용한다.
- 실제 렌더러 전송 시험 3개도 명시적 `ignored`로 분리하고 전체 게이트에서
  렌더러 설정 시 실행한다. 렌더러 시험 명시 실행 수는 18개다. 설정 누락을
  성공으로 처리하던 반환을 제거했다.

사용 명령과 로컬 환경변수는 [시험 안내](../testing.md)에 있다.

## Linux 고정 소스 검증

`git archive 198a47e`로 별도 디스크 사본을 만들고 `spikes/work`·`spikes/vendor`가
없는 상태에서 실행했다. 진행 중이던 새 렌더러 기능 파일은 untracked 상태로
아카이브에서 제외하고 제외 목록을 receipt에 기록했다.

| 실행 | 관찰 결과 |
|---|---|
| `HAE_RHWP=/nonexistent/hae-clean-renderer bash scripts/check.sh` | 종료 0, fmt·전체 Clippy 통과, Rust **1,007 passed / 0 failed / 37 ignored**, `scripts/tests` **73 passed** |
| `python3 -m unittest discover -s tests/oracle` | 종료 0, **153 passed** |
| 로컬 시험 19개를 환경변수 없이 각각 `--ignored --exact` 실행 | 모두 예상대로 실패하고 필요한 로컬 설정을 안내 |
| 전후 소스 파일 SHA-256·자료 디렉터리 검사 | tracked 파일 바이트 동일, 기본 시험이 `spikes/work`·`spikes/vendor`를 만들지 않음 |
| Windows GNU `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 종료 0 |

37개 ignored는 로컬 자료 시험 19개와 실제 렌더러 시험 18개다. 이 중 렌더러 시험은
같은 소스 사본에서 실제 pinned rhwp 0.8.7·글꼴·bubblewrap·raster 작업자를 설정해
다음 명령으로 별도 실행했다.

```sh
cargo test -p hae-exec --test preview -- --ignored --nocapture
cargo test -p hae-exec --test equation_measure -- --ignored --nocapture
cargo test -p hae-render-rhwp -- --ignored --nocapture
cargo test -p hae-cli -p hae-jsonl -p hae-mcp --test renderer_env -- --ignored --nocapture
```

각각 4·1·10·3개, 총 **18개 통과 / 실패 0개**다. 렌더러가 없는 상태로
수식 측정 및 전송 계층의 명시 시험 4개를 강제 실행하면 모두 실패했다.
이 실행은 기존 rhwp 기준이며 새 쪽 묶음 패치를 검증한 결과가 아니다.

빌드 설정은 `CARGO_BUILD_JOBS=3`, `CARGO_PROFILE_DEV_DEBUG=0`,
`CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_PROFILE_TEST_OPT_LEVEL=1`이고,
Cargo target과 TMPDIR는 `/home/mattc/.cache/hwpx-issue7-20261105/` 아래 별도
디스크 경로다. 로컬 근거는 `spikes/work/perfection-20261105/clean-198a47ef-r2/receipt.json`,
`issue7-integration/real-renderer-18-summary.json` 및 명령별 로그에 보존했다.

## Hosted Ubuntu에서 발견한 환경 의존성 후속 수정

위 소스의 GitHub Ubuntu 실행은 `hae-render-rhwp/tests/discovery_env.rs`에서
실패했다. 시험 2단계가 `HAE_RHWP`를 지운 뒤 4·5단계에서 다시 명시하지 않아,
PATH에 설치된 rhwp가 있는 로컬에서는 통과하고 설치가 없는 hosted runner에서는
`renderer executable not found`로 실패하는 시험 준비 문제였다.

부모는 같은 기존 시험 바이너리를 깨끗한 소스 디렉터리에서
`PATH=/usr/bin:/bin`으로 실행해 종료 101을 재현했다. 후속 수정은 시험이 직접
만든 실행 파일을 4·5단계에 명시하고, bad-bwrap 거절과 good-bwrap 통과 검사를
유지한다. 수정 후 해당 시험은 일반 실행과 같은 제한 PATH 실행에서 모두 통과했다.
이는 위 고정 소스의 로컬 성공과 hosted Ubuntu 실패를 함께 기록한 것이다.
후속 커밋의 전체 CI 결과는 별도 실행으로 확인한다.

## 실제 Windows MSVC 실행

[GitHub CI의 Windows 작업](https://github.com/ilikeadofai/hwpx-agent-engine/actions/runs/42020109033/job/127220434085)은
같은 `198a47e`에서 **success**로 끝났다(완료 `2026-11-05T11:37:18Z`).
로그의 도구 체인은 `1.93.1-x86_64-pc-windows-msvc`다.

| Windows 실행 | 결과 |
|---|---|
| `cargo test --workspace --no-run` | 모든 워크스페이스 시험 타깃 컴파일 성공 |
| `cargo test -p hae-model -p hae-edit -p hae-verify -p hae-package -p hae-zip -p hae-xml -p hae-hwp5` | **424 passed / 0 failed** |
| `cargo test -p hae-exec --test path_policy` | **5 passed / 0 failed** |

5개 경로 시험에는 중첩 fixture 경로를 이용한 실제 문서 열기, Unicode·소문자 drive
보존, 원래 verbatim 경로를 제품이 계속 거절하는 검사가 포함된다. Windows 로그 원본
SHA-256과 합계는 로컬 `issue7-integration/windows-native-198a47e-summary.json`에 있다.
전체 워크플로의 Linux 작업 상태는 [해당 실행](https://github.com/ilikeadofai/hwpx-agent-engine/actions/runs/42020109033)에서
별도로 확인한다. 위 로컬 Linux 고정 소스 결과와 Windows 작업 결과는 각각의 근거다.

## 남은 범위

- Windows 전체 저장·잠금 시험 및 이슈 #1/#8의 실행 검증은 별도다. PR #9의 구현은
  이 브랜치에 통합하지 않았다.
- 실제 Windows 한컴오피스의 열기·저장·재열기·조판 대조는 미검증이며
  `nativeComparison=not_checked`다.
- 새 rhwp 쪽 묶음 overlay와 빌드 도구는 후속 기능 작업이다. 위 Rust·Python·Windows
  개수에 후속 작업의 시험을 합산하지 않는다.
