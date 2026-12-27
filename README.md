# hwpx-agent-engine (1.0.0-rc.1)

AI 에이전트와 사람이 같은 명령으로 기존 `.hwpx` 문서를 안전하게 조회·편집·검증하는 독립 문서 엔진입니다.

## 1. 핵심 차별점

**기존 문서를 보존하면서 지정한 부분을 고치는 것**에 집중하며, 기본 새 문서와 문단 생성도 지원합니다([경쟁 분석 §8](docs/research/competitive-gap-analysis.md#8-경쟁-프로젝트-대비-우위열위)).

- **원본 바이트 보존**:
  수정하지 않은 ZIP 항목은 재압축하지 않고 원시 압축 데이터와 로컬 헤더를 그대로 유지합니다.
  무편집 내보내기와 전체 Undo 후 내보내기는 원본 파일과 바이트 단위로 동일합니다(SHA-256 일치).
- **독립 저장 검증 (`hae-verify`)**:
  편집 계층(`hae-edit`·`hae-model`·`hae-exec`)에 의존하지 않는 별도 검증기가 원본 패키지와 선언적 요청만으로 기대 변경을 다시 계산합니다.
  허용되지 않은 XML·자원·미디어·캐시 변경이 있으면 저장 전에 거절합니다.
- **원자적 편집과 Undo/Redo**:
  `command.batch` 중 한 단계라도 실패하면 전체를 원복합니다.
  `dryRun` 사전 검증, `expectedVersion` 버전 충돌 방지, `.hwpwork` 프로젝트 파일 잠금(`flock`), 최대 100단위 스냅샷 Undo/Redo를 지원합니다.
- **한컴오피스 없이 동작**:
  한컴오피스·SDK·COM 설치 없이 전 경로가 독립 실행됩니다.

## 2. 할 수 있는 것 (명령 69개)

단일 레지스트리에 등록된 69개 명령을 모든 인터페이스가 공유합니다([0.3 설계서 §2·§3](docs/superpowers/specs/2026-10-18-hwpx-engine-0.3-design.md)).

- **조회 (12개)**:
  `document.inspect`(구조 개요·편집 가능 여부), `document.stats`(요소·글자 수 통계), `document.validate`(공개 OWPML 사전 대조 — 알 수 없는 요소·속성, 미해결 참조, 카운트 불일치를 오류·경고·정보로 보고), `element.query`, `element.get`, `section.list`, `style.list`(`header.xml` 스타일·글자/문단 모양·테두리·글꼴 이름 조회), `note.list`(각주·미주), `link.list`(하이퍼링크), `trackchange.list`(변경 추적 표식·작성자), `bookmark.list`(책갈피), `memo.list`(메모), `document.validate`(OWPML 사전 대조 문서 검사)
- **텍스트 편집 (2개)**:
  `text.replace`(자소 범위 교체, 길이 0 위치 삽입, `controls:"preserve"` 개체 보존 교체), `text.replaceAll`(문서·범위 전체 정확 일치 일괄 교체)
- **서식 (3개)**:
  `text.format`(자소 범위 굵게·기울임·밑줄·취소선·크기·글자색·문서에 있는 글꼴·위/아래첨자, `charPr` 재사용·단일 추가), `paragraph.format`(정렬·백분율 줄간격·여백·들여쓰기·간격), `paragraph.setStyle`(기존 `styleIDRef` 변경)
- **표 (14개)**:
  `table.get`(격자·병합·셀 조회), `table.insert`(새 직사각형 표·선택적 머리행 굵게/음영·공통 글자 높이·열 정렬·세로 위치·테두리), `table.delete`(표 부분 트리 삭제), `cell.setText`(단일·다문단 `paragraphs`·병합 기준 셀·`allowParagraphCountChange`로 문단 수 변경), `cell.setFormat`(기존 `borderFill`·배경색·여백·세로 위치, 명시적 `createResources`로 검증된 복제 허용), `cell.setSize`(비병합 셀 열·행 크기), `cell.merge`(셀 병합 — 흡수되는 셀의 내용은 기본 거절, `content`로 옮기기·지우기 지정), `cell.split`(병합 셀을 원래 칸으로 나누기), `table.setColumnWidths`, `table.setRowHeights`, `table.insertRow`, `table.deleteRow`, `table.insertColumn`, `table.deleteColumn`
- **수식 (6개)**:
  `equation.list`, `equation.get`, `equation.insert`(새 네이티브 HWP 수식, 표 셀 안에도 삽입), `equation.measure`(설정된 rhwp 렌더러로 수식 스크립트의 HWPUNIT 상자 크기 측정 — 문서 불필요·읽기 전용), `equation.setScript`(일반 텍스트 수식 스크립트 교체), `equation.setProperties`(`baseLine`·`textColor`·`font`·`baseUnit`·`lineMode`·`version`)
- **필드·양식 (3개)**:
  `field.list`, `field.setText`(`CLICK_HERE`·`HYPERLINK` 표시 텍스트 채우기), `form.fill`(라벨 셀 오른쪽·아래 빈 셀 일괄 채우기)
- **쪽 설정·머리말 (5개)**:
  `section.getPage`, `section.setPage`(기존 용지 방향·크기·여백), `section.setPageNumbering`(쪽 시작 방식·번호), `section.setVisibility`(첫 쪽 머리말·꼬리말·쪽번호·테두리·채우기 표시), `header.setText`(기존 머리말·꼬리말 직접 문단 텍스트 교체)
- **그림 (4개)**:
  `picture.list`, `image.insert`(새 정적 PNG/JPEG와 미디어 등록, 표 셀 안에도 삽입), `image.replace`(기존 프레임 유지 정적 PNG/JPEG 교체), `image.fit`(`contain`·`cover`·`stretch` 비율·자르기 맞춤)
- **생성 (3개)**:
  `document.create`(최소 HWPX를 처음부터 만들기), `paragraph.insert`(기준 문단 앞·뒤에 문단 추가 — 문단 모양·글자 모양 복제 또는 `formatFrom` 문단에서 가져오기, 새 nodeId), `paragraph.delete`(표·개체·필드가 든 문단과 구역 속성 문단은 거절)
- **내보내기·저장 (3개)**:
  `document.export`(새 `.hwpx` 저장), `document.exportText`(새 Markdown `.md`·HTML `.html` 파일로 읽기 전용 변환), `project.save`(nodeId·상태를 유지하는 `.hwpwork` 저장)
- **미리보기 (1개)**:
  `document.preview`(격리된 외부 `rhwp`로 SVG·PNG 렌더링), `document.layoutMap`
  (같은 렌더러 추정으로 1-based 물리 쪽 ↔ 기존 `nodeId`를 읽기 전용으로 대응)
- **HWP5 읽기 (1개)**:
  `hwp5.inspect`(구형 `.hwp` 5.0 바이너리의 파일 헤더·구역·문단 텍스트를 열린 문서 없이 읽기 전용 조회)
- **세션·이력·배치·스키마 제어 (11개)**:
  `document.open`, `document.close`, `command.batch`, `history.undo`, `history.redo`, `history.clear`, `document.snapshot`, `snapshot.release`, `document.diff`, `command.list`, `command.describe`

## 3. 할 수 없는 것과 알려진 한계

- **표·문단 구조 생성은 일부만 가능**:
  새 문서(`document.create`), 본문 문단 추가·삭제(`paragraph.insert`·`paragraph.delete`), 기존 표 안의 빈 행·열 삽입(`table.insertRow`·`insertColumn`)까지 지원합니다.
  새 표는 구역 직속 문단 앞·뒤에만 독립 문단으로 삽입합니다. 새 그림·수식은 표 셀 안 문단의 앞·뒤나 빈 셀 안에도 넣을 수 있습니다. 구역·머리말·꼬리말 새 생성, 문단·셀 합치기·나누기, 도형·차트·OLE 편집은 지원하지 않습니다. 객체 생성의 인자와 제약은 [사용 안내](docs/user-guide.md#새-표그림수식과-표-삭제)에 있습니다.
- **읽기 전용 문서와 HWP5 편집 불가**:
  암호화 문서는 열기를 거절합니다. 전자서명·변경 추적 문서는 조회와 무편집 내보내기만 허용합니다.
  구형 `.hwp`(HWP5)는 `hwp5.inspect` 조회만 지원하며 편집·HWPX 변환 저장은 하지 않습니다.
- **Windows 한컴오피스 2024 실기 미검증**:
  한컴 열기·화면 확인은 **Linux 한컴오피스 2020 Beta(11.20.0.989)**에서만 수행했습니다.
  Windows 한컴 2024에서의 열기·저장·재조판은 아직 검증하지 않았으며 `nativeComparison`은 항상 `not_checked`입니다.
- **`rhwp` 미리보기와 한컴 조판의 불일치 가능성**:
  `document.preview`가 만드는 SVG/PNG와 쪽 번호는 외부 렌더러 `rhwp`의 추정치(`renderer-estimated`)입니다.
  실제 한컴오피스의 줄바꿈·쪽 나눔·쪽수와 일치한다고 보장하지 않습니다.
- **미리보기 외부 실행 파일 및 글꼴 폴더 제약**:
  엔진에 렌더러가 내장되어 있지 않습니다.
  미리보기에는 별도의 `rhwp` 실행 파일, `bubblewrap`(`bwrap`), `hae-raster`, 그리고 **작은 글꼴 폴더(`HAE_FONT_DIR`)**가 필요합니다.
  환경 변수(`HAE_RHWP`·`HAE_BWRAP`·`HAE_FONT_DIR`·`HAE_RASTER`)를 지정하면 그 값을 그대로 쓰고, 없으면 실행 파일 옆·`../bin`·개발 트리·`PATH` 순서로 스스로 찾습니다([사용 안내서 §3](docs/user-guide.md), [플랫폼별 격리 보장](docs/decisions/renderer-isolation-platforms.md)).
  글꼴 스캔 상한은 **파일 4,096개·총 64 MiB·파일당 32 MiB**이므로 `/usr/share/fonts` 전체를 지정하면 `RENDERER_UNAVAILABLE`(`memory_limit`)로 거절됩니다.
  WSL이 아닌 Windows는 bubblewrap이 없어 기본적으로 미리보기를 거절하며, `HAE_ALLOW_UNSANDBOXED_PREVIEW=1`을 명시한 경우에만 격리 없이 실행하고 결과에 `SANDBOX_UNVERIFIED`를 남깁니다(PNG 없음).

## 4. 빠른 시작

> **아직 정식 배포판은 없습니다.** GitHub Releases에 올린 파일이 없고, 아래 묶음은 CI가 만든 시험용 결과물입니다.
> 앞으로의 계획은 [로드맵](docs/ROADMAP.md)에 있습니다.

### ① 내려받아 풀기

저장소가 비공개이면 접근 권한이 있는 계정만 받을 수 있습니다. 아래 링크가 404로 나오면 저장소 주인에게 권한을 요청하세요.

1. GitHub에 로그인하고 [release-build 실행 목록](https://github.com/ilikeadofai/hwpx-agent-engine/actions/workflows/release-build.yml)을 엽니다.
2. 초록색 체크가 붙은 최근 실행을 누르고, 맨 아래 **Artifacts**에서 내 컴퓨터에 맞는 것을 받습니다. 오래된 결과물은 GitHub이 지웁니다.
3. 받은 zip을 풀면 실제 묶음과 확인용 `SHA256SUMS`가 나옵니다. 묶음은 아래 명령으로 한 번 더 풉니다.

| 컴퓨터 | Artifact | 안에 든 묶음 | 필요한 것 |
|---|---|---|---|
| Linux x86_64 | `hae-linux-x86_64` | `hae-<버전>-linux-x86_64.tar.gz` | glibc 2.31 이상(Debian 11, Ubuntu 20.04 이후). Alpine은 안 됩니다 |
| Windows x86_64 | `hae-windows-x86_64` | `hae-<버전>-windows-x86_64.zip` | Windows 10 이상. 따로 설치할 것은 없습니다 |

Rust도 한컴오피스도 필요 없습니다. 실행 파일 네 개(`hae`, `hae-jsonl`, `hae-mcp`, `hae-raster`)는 같은 폴더에 두세요.
묶음 안의 [`설치_안내.md`](packaging/설치_안내.md)에 같은 내용이 짧게 들어 있습니다.

묶음을 그냥 풀면 `hae-<버전>-<플랫폼>` 폴더가 생기고 실행 파일은 그 안에 있습니다.
아래 명령은 실행 파일을 `hae` 폴더에 바로 두고, 문서를 넣을 폴더(`in`)와 결과를 받을 폴더(`out`)도 만듭니다.
HAE는 이 두 폴더 안의 파일만 읽고 씁니다. 묶음이 있는 폴더에서 실행하세요.

Linux(`/home/user`는 본인 홈 폴더로 바꿉니다. 뒤의 예시도 같습니다):

```bash
mkdir -p /home/user/hae /home/user/hwpx/in /home/user/hwpx/out
tar -xzf hae-*-linux-x86_64.tar.gz -C /home/user/hae --strip-components=1
```

Windows PowerShell(버전 숫자는 받은 파일에 맞춥니다. `C:\hae`가 이미 있으면 먼저 다른 이름으로 바꿉니다):

```powershell
Expand-Archive hae-1.0.0-rc.1-windows-x86_64.zip C:\
Rename-Item C:\hae-1.0.0-rc.1-windows-x86_64 hae
New-Item -ItemType Directory -Force C:\hwpx\in, C:\hwpx\out
```

### ② `doctor`로 점검하기

```bash
/home/user/hae/hae-mcp doctor --input-root /home/user/hwpx/in --output-root /home/user/hwpx/out
```

```powershell
C:\hae\hae-mcp.exe doctor --input-root C:\hwpx\in --output-root C:\hwpx\out
```

결과의 `checks.inputRoot.ok`와 `checks.outputRoot.ok`가 둘 다 `true`이면 편집할 준비가 된 것입니다.
**미리보기 렌더러가 없으면 맨 위 `ok`는 `false`이고 종료 코드는 1입니다.** 이때도 조회·편집·저장은 됩니다.

### ③ AI 앱에 연결하기

Claude Code:

```bash
claude mcp add --scope user --transport stdio hwpx-engine -- \
  /home/user/hae/hae-mcp --input-root /home/user/hwpx/in --output-root /home/user/hwpx/out
```

Codex:

```bash
codex mcp add hwpx-engine -- \
  /home/user/hae/hae-mcp --input-root /home/user/hwpx/in --output-root /home/user/hwpx/out
```

Claude Desktop은 설정의 개발자 메뉴에서 `claude_desktop_config.json`을 열어 아래처럼 넣고 다시 켭니다. Windows 예시이며, JSON 안에서는 `\`를 두 번 씁니다.

```json
{
  "mcpServers": {
    "hwpx-engine": {
      "command": "C:\\hae\\hae-mcp.exe",
      "args": ["--input-root", "C:\\hwpx\\in", "--output-root", "C:\\hwpx\\out"]
    }
  }
}
```

Windows에서 명령을 쓸 때는 한 줄로 이어 쓰고 경로만 바꿉니다. 경로는 `C:\hwpx\in`처럼 `\`를 쓴 드라이브 경로만 받습니다.
다른 앱의 설정은 [사용 안내서 §3](docs/user-guide.md)에 있습니다.

### ④ 첫 요청

문서가 없어도 해 볼 수 있습니다. AI에게 이렇게 말해 보세요.

> hwpx-engine으로 `/home/user/hwpx/out/연습.hwpx`를 새로 만들어 줘. 제목은 "연습"이고, 문단 하나와 2행 2열 표를 넣어서 `/home/user/hwpx/out/연습-표.hwpx`로 저장해 줘.

가진 문서는 입력 폴더에 넣고 이렇게 말합니다. 원본은 그대로 두고 새 파일로 저장합니다.

> hwpx-engine으로 `/home/user/hwpx/in/신청서.hwpx`를 열어서 "성명" 칸에 홍길동을 넣고, `/home/user/hwpx/out/신청서-작성.hwpx`로 저장해 줘.

열 파일과 저장할 파일은 **전체 경로로** 적으세요. AI는 입력·출력 폴더가 어디인지 모르고, 파일 이름만 주면 HAE가 거절합니다.

### ⑤ 미리보기 준비 (선택)

렌더러 없이도 조회, 편집, 검증, Undo, HWPX 저장, Markdown·HTML 변환이 모두 됩니다.
렌더러가 필요한 명령은 `document.preview`, `document.layoutMap`, `equation.measure` 세 개뿐입니다.

렌더러 `rhwp`는 [edwardkim/rhwp](https://github.com/edwardkim/rhwp)(MIT)라는 다른 프로젝트입니다. 묶음에 들어 있지 않으므로 직접 빌드합니다.
시험에 쓴 판은 v0.8.7, 커밋 `1a76570e833917d15817415a53c09ad61ab3203f`이고([빌드 기록](docs/decisions/stage3-rhwp-rebuild.md)), 빌드에 25분쯤 걸렸습니다.
저장소 전체는 약 4.2 GB라서 `git clone` 대신 이 커밋만 받습니다.

```bash
git init rhwp
cd rhwp
git remote add origin https://github.com/edwardkim/rhwp.git
git fetch --depth 1 origin 1a76570e833917d15817415a53c09ad61ab3203f
git checkout FETCH_HEAD
rustup toolchain install 1.93.1 --profile minimal
rustup run 1.93.1 cargo build --release
cp target/release/rhwp /home/user/hae/
```

> 이 받기 순서를 처음부터 빌드까지 해 본 기록은 아직 없습니다. 빌드 기록은 필요한 파일만 따로 받은 소스로 만든 것입니다.
> 받는 크기도 재지 않았으니 디스크 여유를 넉넉히 두세요.

1. 한글 글꼴 몇 개를 `/home/user/hae/fonts/`에 넣습니다. 합계 64 MiB, 파일당 32 MiB까지입니다.
2. `bubblewrap`(`bwrap`)을 설치합니다. 예: `sudo apt install bubblewrap`. 렌더러는 이 격리 안에서만 실행됩니다.
3. 격리가 되는지 봅니다. `격리 가능`이 나와야 합니다. 오류가 나오면 아래 "격리가 막혀 있을 때"를 보세요.

   ```bash
   bwrap --ro-bind / / --unshare-all true && echo 격리 가능
   ```

4. 다시 `doctor`를 실행해 맨 위 `ok`가 `true`인지 봅니다. `doctor`는 파일과 폴더만 확인합니다. `true`여도 미리보기가 된다는 뜻은 아닙니다.
5. AI 앱을 다시 켜고 실제로 그려 봅니다. 그림이 나오면 끝입니다.

   > hwpx-engine으로 `/home/user/hwpx/out/연습-표.hwpx`를 열어서 첫 쪽을 `document_preview`로 보여 줘.

**격리가 막혀 있을 때**: Ubuntu 23.10부터는 일반 프로그램이 격리 공간(user namespace)을 만드는 것을 AppArmor가 기본으로 막습니다.
이때 미리보기는 `RENDERER_UNAVAILABLE`(`sandbox_unverified`)로 거절됩니다. `bwrap`에만 허용하는 프로필을 추가합니다.
`/etc/apparmor.d/bwrap` 파일이 이미 있으면 덮어쓰지 말고 그 내용을 먼저 확인하세요.

```bash
sudo tee /etc/apparmor.d/bwrap >/dev/null <<'EOF'
abi <abi/4.0>,
include <tunables/global>

profile bwrap /usr/bin/bwrap flags=(unconfined) {
  userns,
}
EOF
sudo apparmor_parser -r /etc/apparmor.d/bwrap
```

이 프로필을 넣으면 이 컴퓨터의 모든 프로그램이 `bwrap`을 거쳐 격리 공간을 만들 수 있어, Ubuntu의 보호가 그만큼 약해집니다.
`sysctl kernel.apparmor_restrict_unprivileged_userns=0`으로도 풀리지만 모든 프로그램에 대한 보호가 꺼지므로 권하지 않습니다.
이 절차는 Ubuntu에서 직접 시험하지 않았습니다. 넣은 뒤 3번부터 다시 확인하세요.

- **기본으로 Linux에서만 됩니다.** Windows에는 같은 격리가 없어 거절합니다([플랫폼별 격리 보장](docs/decisions/renderer-isolation-platforms.md)).

### 소스에서 빌드하기

`rust-toolchain.toml`이 정한 Rust 1.93.1을 씁니다. 저장소 루트에서 실행합니다.

```bash
cargo build --release --locked
```

`target/release/`에 실행 파일 네 개가 생깁니다. 위 예시의 경로를 이 폴더로 바꾸면 됩니다.
Windows에서 빌드할 때와 배포 묶음을 만들 때는 [사용 안내서 §2](docs/user-guide.md)를 보세요.

## 5. 인터페이스

세 실행 파일 모두 동일한 `--input-root`·`--output-root` 경계와 명령 레지스트리를 사용합니다.

- **CLI (`hae`)**:
  `hae run`(단발 명령 실행, 일회성 Undo/Redo는 `SESSION_REQUIRED` 거절)과 `hae script`(단일 세션에서 JSON 단계 배열 실행)를 제공합니다.
- **JSON-lines (`hae-jsonl`)**:
  표준 입출력 한 줄 JSON 요청·응답 서버입니다.
  단일 요청 1 MiB·응답 4 MiB 상한과 `writerId`·`requestSequence` 순서·재전송 검사를 적용합니다.
- **MCP (`hae-mcp`)**:
  stdio JSON-RPC 2.0 서버입니다. 69개 명령을 개별 도구(`text_replace` 등)와 `outputSchema`·4종 annotations로 노출합니다.
  세션형 리비전(`2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`)과 요청별 `_meta`·`server/discover`를 사용하는 `2026-07-28` 리비전을 지원합니다.

## 6. 검증 상태

2026-11-05 고정 소스 `198a47e`의 시험 자료 분리·이식성 결과는
[시험 이식성 검증 기록](docs/decisions/test-portability-2026-11-05.md)에 있습니다.

| 게이트 | 결과 |
|---|---|
| 깨끗한 소스의 `bash scripts/check.sh` (렌더러 없음) | 종료 0 — fmt·Clippy 통과, Rust **1,007 passed / 0 failed / 37 ignored**, `scripts/tests` **73 passed** |
| 같은 소스의 실제 렌더러 명시 시험 | **18 passed / 0 failed** — preview 4·수식 측정 1·adapter 10·전송 계층 3 |
| 독립 Python 오라클 (`tests/oracle`) | 종료 0 — **153 passed / 0 failed** |
| 실제 Windows MSVC CI | 전체 시험 타깃 컴파일, 핵심 7개 크레이트 **424 passed**, 경로 정책 **5 passed** |

Hosted Ubuntu에서는 탐색 시험의 설치 의존성이 드러나 시험 소유 실행 파일로
후속 수정했습니다. 재현과 검증 범위는 위 검증 기록에 함께 남겼습니다.

37개 ignored는 로컬 자료 시험 19개와 별도 실행하는 실제 렌더러 시험 18개입니다.
실행·자료 경계는 [시험 안내](docs/testing.md)를 참고하세요. 실제 stdio MCP는 별도
평가로 기록하며, `37e6dff` 소스의 기존 평가 **146/146**과 새 기능 평가 **47/47**은
[통합 웨이브 기록](docs/decisions/perfection-integration-2026-10-19.md)에 있습니다.
이후 `198a47e`까지 제품 Rust 소스와 Cargo 의존성 파일 바이트는 같습니다.

- Python 오라클의 독립 구현 범위는 `text.replace`·`text.replaceAll`·`cell.setText`(기존 exact-count 경로)·`paragraph.format`·`image.replace`와 0.3의 `equation.setScript`·`equation.setProperties` 7개 명령입니다. `cell.setText`의 opt-in 문단 수 resize는 `hae-verify`의 별도 독립 구현(`cell_resize`)이 소스 문법·provenance·대상 밖 원시 바이트를 재계산합니다. Python 오라클도 resize 결과의 문단별 p/run 속성(알 수 없는 `x:` 포함)과 표 격자·`cellSz`/`cellMargin`/테두리 참조를 검사하며, forged 후보를 `--expect-reject`로 거절하는 시험을 가집니다. Raw section byte 보존의 전체 증명은 Rust 검증기 몫이고 Python 오라클은 그보다 좁은 범위입니다. 나머지 편집은 `hae-verify` 독립 검증 게이트로 검사합니다.
- 실제 문서 읽기·편집·Undo 원본 바이트 일치와 Linux 한컴 2020 Beta 게이트·화면 관찰은 [0.3 최종 통합 검증](docs/decisions/0.3-final-verification.md)에 기록했습니다.
- 이 수치는 모든 문서·인자 조합의 성공이나 Windows 한컴 조판 호환성을 보장하지 않습니다.

## 7. 문서 링크

- 사용 안내서: [docs/user-guide.md](docs/user-guide.md)
- 시험 실행·공개/로컬 자료 경계: [docs/testing.md](docs/testing.md)
- 변경 이력: [CHANGELOG.md](CHANGELOG.md)
- 설계서: [0.3 설계서](docs/superpowers/specs/2026-10-18-hwpx-engine-0.3-design.md) · [0.2 설계서](docs/superpowers/specs/2026-10-18-hwpx-engine-0.2-design.md) · [0.1 설계서](docs/superpowers/specs/2026-10-16-hwpx-engine-0.1-design.md)
- 검증 기록: [0.3 계약 검토 후속 검증](docs/decisions/0.3-contract-followup.md) · [0.3 최종 통합 검증](docs/decisions/0.3-final-verification.md)
- 경쟁 분석: [경쟁 분석·기능 격차 보고서](docs/research/competitive-gap-analysis.md)
- 클린룸·의존성: [클린룸·재사용 기록](docs/decisions/clean-room.md) · [의존성 및 보안 점검](docs/decisions/dependencies.md)

## 8. 라이선스와 클린룸 원칙

- **클린룸 원칙**:
  코어 엔진(`hae-zip`·`hae-xml`·`hae-package`·`hae-model`·`hae-edit`·`hae-verify`·`hae-project`·`hae-exec`·`hae-hwp5`)은 비공개 한컴 SDK·바이너리를 참조하지 않고, 공개 사양(KS X 6101, 한컴 공개 `hwpx-owpml-model` Apache-2.0 등)과 자작 시험 문서 관찰만으로 구현했습니다([0.1 설계서 §12](docs/superpowers/specs/2026-10-16-hwpx-engine-0.1-design.md#12-클린룸-자료-경계), [클린룸 기록](docs/decisions/clean-room.md)).
- **외부 의존성 및 라이선스 경계**:
  직접 의존 크레이트 15개(`quick-xml`, `flate2`, `resvg` 등)는 범용 오픈소스 라이브러리이며 정확 버전(`=`)으로 고정했습니다.
  GPL 계열 코드는 복사하지 않습니다. 외부 렌더러 `rhwp`는 코어에 링크하지 않고 격리된 별도 프로세스로만 실행합니다.
  로컬 글꼴 파일은 렌더링 시 읽기 전용으로 마운트할 뿐 저장소에 포함하거나 재배포하지 않으며, 각 크레이트는 현재 `publish = false`로 설정되어 있습니다.
