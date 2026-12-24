#!/bin/sh
# 앱 번들에 넣을 데몬(thuminald) · CLI(thuminal) · 원격 제어(thuminal-screen)를 빌드해 Tauri externalBin 자리에 둔다.
# 사용법: scripts/prepare-sidecars.sh [debug|release]   (기본 release)
# mise 가 있으면 mise 로(Zig 버전을 맞춘다), 없으면(CI · 컨테이너) PATH 의 cargo 로 빌드한다. CARGO_TARGET_DIR 을 따른다.
set -eu
cd "$(dirname "$0")/.."
PROFILE="${1:-release}"
TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
if command -v mise >/dev/null 2>&1; then CARGO="mise exec -- cargo"; else CARGO=cargo; fi
# x86 에서 nasm 이 없으면 OpenH264 가 어셈블리 없이 빌드돼 원격 제어가 다섯 배 느려진다. 빌드는 되기 때문에 여기서 알린다
case "$TRIPLE" in
  x86_64*) command -v nasm >/dev/null 2>&1 || {
    echo "nasm 이 없다. 원격 제어의 영상 코덱이 느려진다 (Ubuntu: apt install nasm, macOS: brew install nasm, Windows: choco install nasm)" >&2
    [ "$PROFILE" != release ] || exit 1
  } ;;
esac
if [ "$PROFILE" = release ]; then
  $CARGO build --release -p thuminald -p thuminal-cli -p thuminal-screen
else
  $CARGO build -p thuminald -p thuminal-cli -p thuminal-screen
fi
case "$TRIPLE" in *windows*) EXE=.exe ;; *) EXE= ;; esac
TARGET_DIR="${CARGO_TARGET_DIR:-target}"
OUT=apps/desktop/src-tauri/binaries
mkdir -p "$OUT"
for b in thuminald thuminal thuminal-screen; do
  cp "$TARGET_DIR/$PROFILE/$b$EXE" "$OUT/$b-$TRIPLE$EXE"
done
echo "준비함: $OUT ($PROFILE, $TRIPLE)"
