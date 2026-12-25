# thuminal

워크트리마다 터미널과 claude 를 띄워 관리하는 데스크톱 앱 (macOS · Windows · Linux).

- 앱을 끄거나 업데이트해도 터미널은 데몬 밑에서 계속 돈다.
- 재부팅 뒤에는 세션을 되살리고 `claude --resume` 으로 대화를 잇는다.
- 터미널은 Ghostty 엔진(데몬: libghostty-vt, 앱: ghostty-vt.wasm)과 WebGL 렌더러로 그린다.
- 같은 Tailscale 계정의 컴퓨터는 저절로 등록되어 그 컴퓨터의 터미널도 함께 쓴다.
- 다른 컴퓨터의 화면을 별도 창에서 보고 조작한다 (원격 제어).
- 다른 컴퓨터의 앱을 원격으로 업데이트한다. 그 컴퓨터의 앱이 꺼져 있으면 켜서 한다.
- 한 컴퓨터에서 복사한 글 · 그림 · 파일을 다른 컴퓨터에서 바로 붙여 넣는다. 중앙 서버가 없다.

내 기기끼리 쓰는 이 기능들은 켠 채로 시작하고, 처음 켤 때 뜨는 설정 창에서 끌 수 있다.

구조는 [docs/architecture.md](docs/architecture.md).

## 설치

macOS (Apple Silicon):

```sh
curl -fsSL https://raw.githubusercontent.com/whquddn55/thuminal/main/scripts/install.sh | sh
```

설치본은 Apple 공증을 받지 않았다. 브라우저로 받은 `.dmg` 는 Gatekeeper 가 "악성 코드가 없음을 확인할 수 없습니다" 로 막으므로
위 명령으로 설치한다 (curl 로 받은 파일에는 격리 표시가 붙지 않는다). 그 뒤 버전은 앱 안 업데이트로 받는다.
이미 `.dmg` 로 설치했다면 `xattr -dr com.apple.quarantine /Applications/thuminal.app` 로 표시를 지운다.

Windows · Linux 는 [Releases](https://github.com/whquddn55/thuminal/releases) 에서 받는다.

## 개발

```sh
mise install          # Zig 0.16 (libghostty-vt 빌드용)
pnpm install
pnpm dev              # 앱 (개발용 데이터 폴더)
mise exec -- cargo test --workspace
pnpm test
scripts/build-app.sh  # target/release/bundle/macos/thuminal.app
```

## claude 연동

따로 설치하지 않는다. thuminal 이 띄운 셸에서는 `claude` 가 셸 함수로 바뀌어
`claude --plugin-dir <thuminal.app/Contents/Resources/claude-plugin>` 으로 실행된다.
그 실행에만 훅이 들어가 탭에 claude 상태가 보이고, 재부팅 뒤 `claude --resume` 으로 대화를 잇는다.
thuminal 밖의 claude 와 `~/.claude` 설정은 건드리지 않는다.

- 플러그인 원본: `plugins/claude-code/thuminal` (개발 중에는 데몬이 이 폴더를 쓴다)
- 셸 통합: zsh 는 `ZDOTDIR`, bash 는 `--rcfile` 로 사용자 설정을 그대로 읽은 뒤 함수만 더한다 (`crates/thuminal-daemon/src/shell.rs`)
- `command claude` 처럼 함수를 건너뛰면 훅이 빠진다
