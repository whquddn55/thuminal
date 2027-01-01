# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

thuminal 은 Orca 를 다시 만드는 데스크톱 앱이다 (macOS·Linux·Windows, 원격 웹·안드로이드 앱 포함): 워크트리마다 터미널·claude·브라우저 칸을 띄우고, 앱을 꺼도 터미널은 데몬 밑에서 계속 돈다. 구조와 설계 이유는 `docs/architecture.md` 가 원본이다. 이 파일은 그 위에서 일할 때 알아야 할 것만 적는다.

## 명령

```sh
mise install                         # Zig 0.16 (libghostty-vt 빌드용). cargo 는 반드시 mise exec 로
pnpm install
pnpm dev                             # 사이드카(thuminald, thuminal) 디버그 빌드 + tauri dev. 데이터 폴더 ~/scratch/thuminal/main/dev-home
mise exec -- cargo test --workspace
mise exec -- cargo test -p thuminal-layout browser_doc      # 크레이트 하나, 이름으로 시험 하나
mise exec -- cargo clippy --workspace --all-targets
pnpm test                            # vitest (packages/engine-ghostty-wasm · packages/ui)
pnpm -C packages/ui test             # 화면 시험만
pnpm -C packages/engine-ghostty-wasm exec vitest run -t "조합"   # 이름으로 시험 하나
pnpm -r typecheck
scripts/build-app.sh                 # 데스크톱 설치본 (macOS target/release/bundle/macos/thuminal.app, Linux deb · AppImage)
scripts/release.sh 0.2.0             # 버전을 올려 커밋 · 태그. git push origin main v0.2.0 → Release 워크플로가 세 OS 설치본 · 업데이트 파일 · daemon-build.json 을 초안 Release 에 올린다. 게시해야 앱 업데이트에 잡힌다
pnpm -C apps/web build               # 원격 접속 웹 화면 (데몬이 apps/web/dist 를 낸다)
scripts/build-android.sh             # 안드로이드 앱 → apps/web/public/download/thuminal.apk (JDK 17·21, ~/Library/Android/sdk 와 NDK. Rust 라이브러리는 build-android-native.sh)
```

- Rust 가 없는 컴퓨터(서버 등)에서는 Rust · Docker 이미지를 따로 받아 빌드하지 않는다. 커밋을 push 하고 GitHub CI(`ci.yml`, 4~5분)로 시험한다: `gh run list -L 3` · `gh run watch <id> --exit-status` · 실패하면 `gh run view <id> --log-failed`.

- CLI 를 개발 데몬에 대고 돌릴 때: `THUMINAL_HOME=~/scratch/thuminal/main/dev-home target/debug/thuminal pane ls --all`. `THUMINAL_HOME` 이 없으면 기본 폴더(macOS `~/Library/Application Support/thuminal`, Linux `~/.local/share/thuminal`)의 다른 데몬을 본다.
- 다른 컴퓨터(예: Windows) 데몬에 CLI 를 댈 때: 앱의 원격 컴퓨터에 있으면(같은 Tailscale 계정이면 저절로 들어온다) `THUMINAL_HOME=~/Library/Application\ Support/thuminal target/debug/thuminal --host <이름> term ls` (`host ls` 로 목록, `run -- <명령>` 으로 명령 한 줄). `hosts.json` 의 주소로 원격 접속에 붙는다. 그 컴퓨터에 탭을 열어(`tab new --in <워크트리>`) 명령이나 claude 를 돌려 보며 확인한다. ssh 는 쓰지 않는다 (thuminal 이 실행한 claude 는 플러그인 훅이 막는다). 이 `THUMINAL_HOME` 은 사용자의 실제 앱 데이터라, 시험은 임시 데몬 둘(한쪽 `hosts.json` 에 다른 쪽을 등록)로 한다.
- 데몬 코드를 바꾼 뒤: `scripts/prepare-sidecars.sh debug` 로 데몬 · CLI 를 빌드해 사이드카 자리에 두고 데몬에 `SIGTERM`(예: `pkill -TERM -f "thuminald --home …dev-home"`). 앱이 새 데몬을 띄우고, 세션은 화면 저장본으로 되살아나며 claude 는 `--resume` 으로 이어진다. `thuminal daemon stop` 은 세션 기록을 지우므로 되살아나지 않는다.
- 업데이트 서명 키는 `~/.tauri/thuminal.key`(암호는 macOS 키체인 `thuminal-updater-key`), CI 는 GitHub secret `TAURI_SIGNING_PRIVATE_KEY(_PASSWORD)` 를 쓴다. 키를 잃으면 이미 설치된 앱이 다음 버전을 받지 못한다. 안드로이드 앱은 처음 만든 Mac 의 디버그 키(`~/.android/debug.keystore`)로 서명하고, CI 는 같은 키를 secret `ANDROID_KEYSTORE_BASE64` 로 받는다 (키가 다르면 폰에 덮어 깔지 못한다). macOS 앱은 자체 서명 인증서 "thuminal codesign"(`scripts/make-codesign-cert.sh`, `~/.tauri/thuminal-codesign.p12`, CI secret `APPLE_CERTIFICATE(_PASSWORD)`)으로 서명한다. ad-hoc 이면 업데이트마다 macOS 권한을 다시 묻고, 인증서를 잃어도 한 번 다시 묻는다.
- 시험은 사용자의 dev-home 세션에 입력을 보내지 말고 따로 띄운 데몬(`target/debug/thuminald --home <임시 폴더>`)에서 한다. `pnpm dev` 가 떠 있으면 Rust 가 바뀔 때마다 tauri 가 옛 사이드카(`src-tauri/binaries`)를 `target/debug/thuminald` 에 덮어쓰므로, 빌드한 바로 뒤에 바이너리를 다른 곳에 복사해 그것을 띄운다. 훅(에이전트 상태)까지 보려면 `THUMINAL_CLAUDE_PLUGIN=plugins/claude-code/thuminal`, 웹 화면은 `THUMINAL_WEB_ROOT=apps/web/dist` 와 `thuminal remote on --port <빈 포트>` 로 본다.

## 큰 그림

```
apps/desktop (Tauri) ── packages/ui (React)        ← 화면. 데몬 것을 받아 그리기만 한다
     │ HostApi 구현        ├ term-core (인터페이스·프로토콜 TS 타입)
     │                    ├ engine-ghostty-wasm, renderer-webgl, themes
     ▼
crates/thuminal-client ── crates/thuminal-cli (thuminal 명령)
     ▼ 유닉스 소켓, 프레임 [길이 u32][종류 u8][내용]
crates/thuminal-daemon (thuminald) ── thuminal-layout, thuminal-engine(-ghostty), thuminal-pty(-portable), thuminal-workspace(+vcs-git)
crates/thuminal-screen (원격 제어 · 클립보드: host · clipboard 는 데몬이, view 창은 앱 · CLI 가 띄운다) ── thuminal-screen-core, -screen-x11, -screen-wayland, -screen-macos, -screen-windows, thuminal-codec-{openh264,vaapi}, thuminal-clipboard(-x11 · -windows · -macos), thuminal-audio-{opus,pulse,cpal}
plugins/claude-code/thuminal  ← claude 훅 → `thuminal agent report` → 데몬
```

- **바깥 기술은 인터페이스 뒤에 있다.** 엔진·PTY·git·렌더러·앱 껍데기는 trait/interface 로 정의하고 어댑터는 따로 둔다. 어댑터를 고르는 곳은 `crates/thuminald/src/main.rs`, `crates/thuminal-screen/src/adapters.rs`, `apps/desktop/src/main.tsx`, `apps/web/src/main.tsx` 뿐이다.
- **배치(탭·칸 트리·크기·포커스)의 주인은 데몬이다.** 앱과 CLI 는 `layout` 요청(`LayoutOp`)을 보내고, 데몬이 `thuminal-layout` 으로 트리를 바꾼 뒤 `layout_changed` 이벤트로 알린다. 앱은 돌려받은 배치를 통째로 바꿔 끼운다. 새 터미널이 필요한 op 는 데몬이 세션을 먼저 띄우고, 실패하면 배치를 되돌린다. 배치는 `layout-v1.json` 에 남고, 데몬이 다시 뜨면 `restored_from` 으로 옛 세션 번호를 새 번호로 바꿔 끼운다.
- **workspace** 는 워크트리 절대 경로, `"floating"`(플로팅 패널), `"other"`(워크트리 밖) 중 하나다. `CreateSession` 으로 만든 세션은 꼬리표(`worktree`, `floating`)로 정한 workspace 의 새 탭에 들어간다.
- **칸 내용**은 `terminal { session }` 또는 `doc { doc: map }` 이다. 문서 칸 종류는 `doc.kind` 로 가른다: `diff`, `file`, `browser`(`url`). 데몬은 doc 의 뜻을 모른다.
- **세션 하나 = PTY 하나 + 엔진 하나**, 세션 전용 스레드(actor)가 엔진을 혼자 든다 (`daemon/src/session.rs`). 터미널 질의(커서 위치, OSC 10/11 색 등)는 데몬 엔진만 답한다. 앱 엔진은 답하지 않는다.
- **에이전트 상태**는 claude 훅이 알려 준다. 훅 이벤트 → 상태 규칙은 `daemon/src/manager.rs` 의 `next_agent` 에 있고, 세션 환경의 `THUMINAL_HOME`·`THUMINAL_SESSION_ID`·`THUMINAL_CLI` 로 그 데몬에 닿는다. claude 는 셸 함수가 부르는 실행기 `shell/claude-launch` 가 `--plugin-dir` 로 이 플러그인을 그 실행에만 얹고, 에이전트 설정(권한 옵션·팀)을 붙인다 (`daemon/src/shell.rs`). 답이 끝난 뒤 남은 백그라운드 작업은 둘로 가른다 (`agent.background`, 부 버전 34): 서브에이전트가 남으면 아직 일하는 중(`agents`), 개발 서버 같은 명령만 남으면 마친 답(`background`)이다. 화면 규칙은 `ui/src/agent-status.ts`, 데몬 쪽 짝은 `push.rs` 의 `status_of`, 안드로이드 첫 화면은 `home.html` 이라 셋을 같이 고친다. 다시 켠 뒤의 점은 대화 기록 끝을 읽어 정한다 (`daemon/src/last_turn.rs`). 시험은 `cargo test -p thuminal-client --test agent_state`.
- **agy(Antigravity CLI)** 도 에이전트로 본다: 셸 `agy` 함수 → `shell/agy-launch` 가 agy 전역 플러그인 폴더(`~/.gemini/config/plugins/thuminal`)에 훅을 두고(한 실행에만 얹는 인자가 없다), CLI 가 agy 훅을 claude 훅 이름으로 바꿔 `kind: "agy"` 로 알린다 (`cli/src/agy.rs`). 대화 기록은 `daemon/src/agy.rs` 가 읽는다. 권한 묻기 훅이 없어 "부름" 상태는 없다.
- **대화 보기**: claude 칸은 기본으로 터미널 대신 대화 화면으로 그린다 (`ui/src/chat/`, 칸의 [원본] 단추 · ⌘⇧J 로 오간다). 팀원 팝업은 원본(터미널)이 기본이고, 팝업 머리의 [대화] 단추로 그 팀원만 바꾼다. claude 는 그대로 TUI 로 돌고, 데몬이 대화 기록(jsonl)을 `ChatItem` 조각으로 정규화해 `agent_chat` 으로 준다 (`daemon/src/chat.rs`, 기록 줄 모양은 여기만 안다). 기록이 자라면 `agent_chat_changed`. 입력 · 중단 · 묻는 창 답은 PTY 에 키로 넣는다. 대화 보기는 터미널에 붙지 않아 세션 크기를 건드리지 않는다. 화면은 한 차례의 답과 도구 호출을 카드로 묶고 도구 호출을 접힌 요약 줄로 두며, 입력창 카드 아래 줄에 모델 · 생각 강도 · 권한 · 컨텍스트를 둔다. 화면에 다시 붙거나(`subscribe`) 에이전트 기록 id · 경로가 바뀌면 대화 피드를 다시 읽는다.
- **원격 접속**: 데몬이 Tailscale 주소(기본 6780)에서 웹 화면과 웹소켓 `/ws` 를 낸다 (`daemon/src/remote.rs`). 웹소켓 메시지 하나가 길이 머리를 뗀 프레임 하나라 유닉스 소켓과 같은 처리(`Server::serve_stream`)를 탄다. 같은 Tailscale 계정의 기기는 토큰 없이 받고(`tailnet.rs`, 규칙은 `Remote::authorize`), 옛 토큰(`remote.json`)은 deprecated 다. 웹 화면에서 데몬 HTTP 를 새로 부를 때는 머리 `x-thuminal-client` 를 붙인다 (없으면 다른 웹 페이지로 보고 막는다). 웹 껍데기는 `apps/web`(HostApi = `web-host.ts`), 좁은 화면은 `ui/src/MobileApp.tsx`, 안드로이드 앱(`apps/android`)은 그 웹 화면을 띄우는 WebView 껍데기다. 세션 크기는 마지막으로 입력한 화면을 따른다 (`TerminalController.claimSize`).
- **원격 호스트**: 데스크톱 앱이 다른 컴퓨터 데몬에도 붙는다 (`hosts.json`, Tauri 명령마다 `host`). 같은 계정 컴퓨터는 저절로 등록한다 (`src-tauri/src/hosts.rs`). 화면은 호스트마다 `AppModel` 하나(로컬이 root)이고, 창 전체 상태(`WINDOW_KEYS`)는 root 가 들고 자식이 비춘다. 고른 곳은 (`activeHost`, 그 모델 `active`), 읽은 때·최근 키는 `placeKey`(`<호스트>|<ws>`). 끌어 놓기는 같은 `data-host` 안에서만.
- **원격 제어**: `thuminal-screen` 이 데몬과 다른 프로세스로 화면을 내고(`host`) 별도 창으로 본다(`view`, winit · wgpu · egui, 웹뷰 아님). `/ws` 의 `open_screen`(부 버전 28)으로 한 번 쓰는 표를 받아 QUIC 로 직접 붙는다. 데몬 쪽은 `daemon/src/screen.rs`, 창을 띄우는 것은 `thuminal-client` `screen.rs`. 화면을 내보내는 것은 Linux(X11 · Wayland) · macOS · Windows 다. Wayland 는 그 컴퓨터에서 허용해야 보인다. macOS 는 권한(화면 기록 · 손쉬운 사용)이 업데이트해도 남도록 고정 번들 id 의 도우미 앱 `thuminal-screen.app`(`scripts/bundle-screen-app.sh`)을 데몬이 `open` 으로 띄운다. 번들 id 나 서명을 바꾸면 사용자가 권한을 다시 줘야 한다. 모니터 없는 Linux 에는 가상 화면을 스스로 만든다(`thuminal-screen virtual`, 부 버전 35. 다른 화면이 있으면 만들지 않는다). 맥에는 보는 창에서 가상 모니터를 더하고 끌어서 배치한다(`ExtraMonitors`, `thuminal-screen-macos/src/virtuals.rs`, 부 버전 36. 지울 때까지 남고 그 맥에서는 메뉴 막대 · 설정 · `thuminal screen remove-monitors` 로 지운다). 필요한 OS 권한은 처음 설정 창(`ui/src/Setup.tsx`)과 설정 → 권한이 보인다 (`ui/src/Permissions.tsx`, 요청 `screen_access`). 권한이 더 필요한 기능을 만들면 거기에 줄을 더한다. Windows 의 잠금 화면 · 관리자 승인 창은 따로 켜야 보이는 SYSTEM 서비스(`thuminal-screen-service`)가 맡고, 권한을 다루는 코드는 그 크레이트에만 둔다. 고칠 때는 `docs/architecture.md` 의 안전 규칙을 지킨다. x86 은 nasm 이 있어야 코덱이 빠르다. 안드로이드 앱에서도 본다(`ScreenActivity` + `crates/thuminal-screen-android`, 폰에서 PC 로만). 기능과 화면은 TailRemote 를 거의 그대로 따라가고 더 낫게 만들 것은 고친다. 다만 그쪽은 AGPL 이라 소스는 옮기지 않고, 문서와 동작을 보고 새로 쓴다.
- **클립보드 공유**: 데몬마다 기록 전체를 들고(`daemon/src/clipboard/`, `clipboard.sqlite`) 없는 것만 서로 당겨 간다. 중앙 서버가 없다. 이 컴퓨터의 클립보드를 읽고 쓰는 것은 도우미 `thuminal-screen clipboard`(`thuminal-clipboard` 인터페이스, 지금은 X11 · Windows · macOS)다. 같은 계정으로 확인한 상대에게만 주고(`RemotePeer.account`), 정한 적이 없으면 앱이 처음 켜질 때 켠다 (`store.ts` `turnOnDefaults`). 부 버전 29. 폰과는 `/api/clip` 으로 주고받고 새 복사는 FCM 신호로만 알린다 (`clipboard/phone.rs`, 안드로이드 `Clips.java`). 시험은 `cargo test -p thuminal-screen --test clipboard` (Xvfb. 도우미는 Xvfb 를 나누지 않으므로 손으로 볼 때는 `THUMINAL_X11_DISPLAYS=<번호>` 로 정해 준다), macOS 는 `--test clipboard_macos` (CI 나 `THUMINAL_LIVE=1`). 화면은 `ui/src/clipboard/`, 상태는 root 모델의 `clipboard`.
- **파일 보내기**: 데몬마다 같은 id 의 일을 디스크에 들고, 파일을 이은 바이트 줄 하나를 받는 쪽이 `/api/transfer/<id>/data` 에서 당긴다 (`daemon/src/transfer/`, 부 버전 37). 폰 · 브라우저는 데몬이 없어 올리고(PUT), 폰에는 FCM `kind: "files"` 로 알린다 (안드로이드 `Files.java` · `FilesService.java`). 같은 계정으로 확인한 그 상대 기기에만 준다. 화면은 `ui/src/transfer/`, 상태는 root 모델의 `transfers`, CLI 는 `thuminal file`. 시험은 `cargo test -p thuminal-client --test transfer` 이고, 시험 데몬은 `THUMINAL_DOWNLOADS` 나 `folder` 로 받는 곳을 임시 폴더로 준다 (안 주면 진짜 다운로드 폴더에 쓴다).
- **에이전트 팀**: claude 에게 가짜 tmux 를 보여 팀원 칸 명령(`split-window`, `respawn-pane`, `kill-pane` …)을 데몬이 받는다 (`daemon/src/teams.rs`). 팀원은 칸 트리에 없는 세션이고(`layout=none`, 꼬리표 `team.*`), 화면은 리더 칸 위 팝업(목록 → 팀원 터미널)으로 그린다 (`ui/src/TeamPanel.tsx`). 터미널끼리 겹치면 `RenderTarget.layer` 가 큰 것을 위에 그린다.

### 화면 (`packages/ui`)

- shadcn(new-york, Radix, `components/ui/`) + Tailwind v4 + phosphor 아이콘. 상태는 zustand 하나: `store.ts` 의 `AppModel` (컴포넌트는 `useApp(selector)`, 동작은 `useModel()`). 터미널 컨트롤러(엔진·붙기)는 상태가 아니라 zustand 밖에 둔다.
- 터미널 그림판(WebGL 렌더러)은 **면마다 하나**다 (메인 면, 플로팅 패널). 칸 자리는 DOM 이 잡고 글자는 그 위 canvas 가 그린다. 칸이 옮겨지면 `renderer.layout()` 을 불러야 자리가 다시 잡힌다.
- 끌어 놓기는 pointer 이벤트로 직접 한다 (`dnd.ts`). 놓을 곳은 `data-drop-pane`, `data-drop-tabbar`(+`data-tab-index`), `data-drop-workspace` 속성으로 찾는다.
- **브라우저 칸**은 Tauri `unstable` 자식 웹뷰(진짜 WKWebView)를 칸 자리에 얹는다 (`src-tauri/src/browser.rs`, `ui/src/BrowserPane.tsx`). 웹뷰는 메인 웹뷰 **밑**에 깔고 메인 웹뷰 바탕을 투명하게 한다: 칸을 감싼 요소는 바탕을 칠하지 않고 층마다 바탕판이 칸 자리만 잘라 내며(`ui/src/browser-layer.tsx`), 그 자리의 마우스는 화면이 알린 사각형(`browser_layer`)대로 껍데기가 밑으로 넘긴다 (macOS 내용 뷰 `hitTest:`, Linux input shape). Windows 는 WebView2 를 Visual 호스팅으로 직접 띄워 창 DirectComposition 트리(메인 웹뷰 밑)에 깔고, 마우스는 칸 자리 div 가 받아 `browser_input` 으로 넘긴다 (`src-tauri/src/browser/win.rs`). 칸 위에 떠서 마우스를 받는 것에는 `data-browser-cover` 를 붙인다. 페이지가 키보드를 잡고 있으면 ⌘ 단축키를 `thuminal-key://` 이동으로 바꿔 메인 웹뷰로 넘긴다. capabilities 는 메인 웹뷰(`webviews: ["main"]`)에만 준다.
- **터미널 글꼴**은 설정창 값(`ui/src/terminal-font.ts`, localStorage)이다. 기본은 Orca 와 같은 SF Mono 14px · 굵기 500. WebKit 은 시스템 SF Mono 를 `ui-monospace` 로만 주고, 사용자 설치 글꼴은 숨기므로 껍데기(`fontFaces` · `fontSource`)에서 파일을 받아 직접 등록한다. 시작할 때는 보통 굵기 면만 기다리고 굵게 · 기울임 면은 뒤에서 받는다. 글꼴이 바뀌거나 남은 면이 들어오면 면의 렌더러를 새로 만든다.
- **시작 화면**(`ui/src/boot.ts`): 저장된 테마를 맨 먼저 입히고, 엔진 · 글꼴 · 데몬 목록 다섯을 받는 동안 화면 전체를 진행 막대로 덮는다. root 모델이 처음 다 읽으면 걷는다.
- **화면 보호기**(`ui/src/gym/`, 설정창 "화면 보호기", 처음엔 꺼짐): 창 안 입력이 정한 분 동안 없으면 창 전체를 헬스장 화면으로 덮는다. 그림(`map` · `sim` · `rig` · `render`)은 `~/workspace/sleep-monitor/src/world` 것을 그대로 가져왔고, 사람 상태는 데몬 `SessionInfo.agent`(+`tool_count` · `tool_failed_at`)로 `feed.ts` 가 만든다. 로컬 세션만 그린다. macOS 는 브라우저 칸 마우스가 메인 웹뷰를 거치지 않아 껍데기가 `hitTest:` 에서 `input` 이벤트로 알린다. 잠금(`gym/lock.ts`)은 thuminal 전용 암호를 소금 친 해시로 localStorage 에 두고, 잠긴 채 끄면 다시 켤 때도 잠긴 채 시작한다. 잊으면 데이터 폴더에 `idle-lock-reset` 파일을 만들고 다시 켠다 (Tauri `idle_lock_reset`).
- **테마** 하나로 세 곳을 맞춘다: 화면 토큰(`<html>` CSS 변수, `themes` 의 `uiTokens`), 앱 엔진 기본색(`setColors`), 데몬 엔진 기본색(`set_terminal_colors`).
- 한글 IME: 조합 중인 글자는 엔진 `setPreedit` 으로 커서 자리에 밑줄로 그린다. textarea 는 조합이 모두 끝난 뒤에만 비운다 (WebKit 은 다음 글자 조합 시작이 앞 글자 조합 끝보다 먼저 오기도 한다). 입력 소스를 바꾼 직후 입력기가 붙지 않아 자모가 keyCode 229 없이 하나씩 오면 `hangul.ts` 가 직접 묶는다.

## 지킬 것

- **프로토콜 타입은 두 벌이다.** 원본은 `crates/thuminal-protocol/src/{message,layout}.rs`, TS 쪽은 `packages/term-core/src/protocol.ts`. 와이어 모양을 바꾸면 둘을 같이 바꾼다. enum 은 serde `tag = "type"`(op 는 `tag = "op"`), snake_case 다. 새 필드는 `#[serde(default)]` 로 옛 데몬·앱과 맞춘다.
- **새 요청을 만들면 `PROTOCOL_MINOR` 를 올리고, 화면은 데몬 부 버전을 보고 옛 데몬에는 보내지 않는다.** 부 버전 12 까지의 데몬은 모르는 요청을 받으면 연결을 끊는다 (화면이 다시 붙어 같은 요청을 또 보내며 맴돈다). 원격 컴퓨터의 데몬은 앱보다 옛 버전일 수 있다.
- 상태 줄의 모델 · 강도는 claude 가 알린 실제 값만 믿는다: 구조화 세션은 `get_settings` 의 `applied`, 터미널 claude 는 상태 줄 JSON. 답 프레임의 모델이나 요청이 성공했다는 것만으로 표시를 바꾸지 않는다. 고르는 동작은 `chat/picks.ts` 로 차례를 세운다.
- 폰 · 태블릿인지는 화면 폭이 아니라 `usesTouchKeyboard()` 로 가른다. 글을 쓰는 입력칸은 거기서 Enter 로 보내지 않는다.
- 시험하며 터미널 claude 에 `/model` · `/effort` 를 치지 않는다. 사용자의 `~/.claude/settings.json` 기본값이 바뀐다.
- 껍데기의 `input`(Input 프레임)은 그 연결에서 터미널로 붙은(attach) 세션에만 들어간다. 터미널에 붙지 않고 키를 넣는 화면(대화 보기)은 `sendText`(`send_text` 요청)를 쓴다. 키를 틈을 두고 여러 번 넣을 때는 화면에서 기다리지 말고 `sendKeys`(`send_keys`)로 한 번에 맡긴다 (보내고 바로 화면을 닫으면 반만 들어간다).
- 앱의 데몬 요청은 대부분 generic `daemon_request` Tauri 명령으로 그대로 넘어간다 (`tauri-host.ts` 의 `req()`). 새 요청에 Tauri 명령을 늘릴 필요는 보통 없다.
- 데몬은 바깥 환경의 `THUMINAL_*`, `ORCA_*`, `CLAUDE_CODE_*` 를 세션에 물려주지 않는다 (`SCRUBBED_ENV_PREFIXES`). 세션 안 CLI 가 써야 하는 값은 데몬이 다시 넣는다.
- 단축키는 Orca 와 같게 둔다 (⌘1~9 워크트리, ⌃1~9 탭, ⌘⌥←→ 방문 기록, ⌘⌥A 플로팅, ⌘D/⌘⇧D 나누기, ⌘⇧J 에이전트 대화 ↔ 원본). thuminal 에만 있는 칸 방향 이동은 ⌃⌘방향키, 크기는 ⌃⌘⇧방향키, 클립보드 기록은 ⌥⌘V 다. ⌘+ ⌘- ⌘0 은 터미널에 포커스가 있으면 모든 터미널 글자 크기, 아니면 앱 화면 배율(Tauri 웹뷰 확대)이다 (`ui/src/App.tsx` `useShortcuts`). Windows · Linux 는 누른 키를 macOS 자리로 바꿔 읽는다 (`ui/src/platform.ts` `appMods`): ⌘ 는 Ctrl(터미널과 겹치는 Ctrl+D · W · L 등도 앱이 가져간다), ⌃1~9 탭은 Alt+1~9, ⌃⌘방향키는 Ctrl+Alt+방향키, ⌘⌥←→ 는 Alt+←→, 터미널 단어 이동은 Ctrl+←→. 화면에 쓰는 단축키 글자는 `keyLabel("⌘D")` 로 바꿔 보인다.
- 주석·문서·CLI 도움말·출력은 한국어 `-다` 평서형이다. 주변 코드의 주석 밀도와 말투를 따른다.
- 화면 글(앱·웹·폰, 화면에 뜨는 데몬·클라이언트 오류, 알림)은 해요체다 ("열린 터미널이 없어요", "이 기기를 지울까요?"). 단추·메뉴·상태·칸 머리 같은 짧은 이름은 명사로 쓴다 ("저장", "작업 중", "응답 대기"). 낱말은 개발자가 흔히 쓰는 말로: 버전(판 아님), 연결(붙다 아님), 실행·시작(띄우다 아님). 칸·탭·워크트리는 화면 이름이라 그대로 쓴다. 문장 안에 em dash 를 쓰지 않는다.
- CLI 는 orca CLI 와 호환하지 않는다. 명령 하나 = 연결 하나 + 바꾸는 요청 하나가 원칙이고, 대상(`p7`, `t3`, `s12`, `.`)은 데몬이 푼다.
- **macOS 알림에 `mac-notification-sys` 나 `tauri-plugin-notification`(속으로 같은 것을 쓴다)을 쓰지 않는다.** 처음 알림을 보낼 때 `NSBundle` 번들 id 를 바꿔치기(swizzle)해서, 그 뒤로 앱이 macOS 에 Finder 로 보이고 입력기(IMK)·창 끌기가 몇 초씩 막힌다. 알림은 앱이 `UNUserNotificationCenter` 로 직접 보낸다 (`src-tauri/src/notify.rs`). 이 API 는 서명된 `.app` 번들 안에서만 되므로 `pnpm dev` 도 `scripts/dev-app-runner.sh` 가 개발 앱을 `target/debug/thuminal-dev.app`("thuminal dev")으로 임시 서명해 실행한다.
- 데몬의 연결마다 읽기 루프는 세션·배치 요청을 받은 차례대로 처리한다. git·파일처럼 오래 걸리는 요청은 `server.rs` `is_slow` 에 넣어 따로 돌린다 (안 그러면 같은 연결의 키 입력·붙기가 그 뒤에 줄을 선다).
- **업데이트는 데몬 코드가 바뀐 때만 데몬을 다시 시작한다.** 기준은 앱 버전이 아니라 `thuminal_protocol::DAEMON_BUILD` 이고, Release 워크플로가 `daemon-build.json` 을 함께 올려 업데이트 확인(`update.rs`)이 새 버전의 빌드 id 와 떠 있는 데몬 빌드를 견줘 확인 창에 재시작 여부를 알린다. 데몬은 설치본 밖 `runtime/<빌드 id>/` 복사본으로 돌아 앱을 업데이트해도 산다 (`thuminal-client` `runtime.rs`. Windows 는 방화벽 허용이 이어지게 늘 `runtime/daemon/`). 다른 컴퓨터의 앱은 `thuminal --host <컴퓨터> update` 나 설정 → 원격 컴퓨터의 [업데이트]로 업데이트한다 (`daemon/src/app_update.rs`, 부 버전 33).
- `libghostty-vt` 는 crates.io 판에 snapshot API 가 없어 git rev 를 고정해 쓴다 (`Cargo.toml`). 스크롤백 바이트 한도 기본값이 작아 엔진을 만들 때 풀어 준다.

## 빌드와 용량 (이 PC)

공통 규칙은 `~/.claude/CLAUDE.md` 에 있다.

- Rust 중간 결과는 `target/` 이 아니라 USB 하드(`~/mnt/cache/cargo-build/<해시>`)에 쌓인다. 완성된 실행 파일은 그대로 `target/debug`, `target/release` 에 있다
- `CARGO_TARGET_DIR` 를 바꾸지 않는다. 지금 위치는 `cargo metadata --no-deps --format-version 1 | jq -r .build_directory` 로 본다
- JS 는 pnpm 만 쓴다
