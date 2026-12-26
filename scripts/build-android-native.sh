#!/bin/sh
# 안드로이드 앱의 원격 제어 라이브러리(crates/thuminal-screen-android)를 만들어 앱의 jniLibs 에 둔다.
# 쓰기: scripts/build-android-native.sh [arm64-v8a] [x86_64] (없으면 arm64-v8a)
# 필요: Rust, Android NDK (ANDROID_NDK_HOME, 없으면 ANDROID_HOME/ndk 의 가장 새것)
set -eu
cd "$(dirname "$0")/.."
sdk="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
ndk="${ANDROID_NDK_HOME:-}"
[ -n "$ndk" ] || ndk=$(ls -d "$sdk"/ndk/* 2>/dev/null | sort -V | tail -1)
[ -d "$ndk" ] || { echo "Android NDK 가 없다. sdkmanager 'ndk;27.2.12479018' 로 깔거나 ANDROID_NDK_HOME 을 준다" >&2; exit 1; }
bin=$(ls -d "$ndk"/toolchains/llvm/prebuilt/*/bin | head -1)
out=apps/android/app/src/main/jniLibs
rm -rf "$out"
[ $# -gt 0 ] || set -- arm64-v8a
for abi in "$@"; do
  case "$abi" in
    arm64-v8a) triple=aarch64-linux-android ;;
    x86_64) triple=x86_64-linux-android ;;
    *) echo "모르는 종류: $abi" >&2; exit 1 ;;
  esac
  rustup target add "$triple" >/dev/null 2>&1 || true
  low=$(echo "$triple" | tr - _)
  up=$(echo "$low" | tr a-z A-Z)
  # minSdk 30 에 맞춘다. 16KB 페이지를 쓰는 폰에서도 열리게 맞춰 놓는다
  env "CC_$low=$bin/$triple"30-clang "AR_$low=$bin/llvm-ar" "CARGO_TARGET_${up}_LINKER=$bin/$triple"30-clang \
    "CARGO_TARGET_${up}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384" \
    cargo build --release -p thuminal-screen-android --lib --target "$triple"
  mkdir -p "$out/$abi"
  "$bin/llvm-strip" -o "$out/$abi/libthuminal_screen_android.so" "${CARGO_TARGET_DIR:-target}/$triple/release/libthuminal_screen_android.so"
done
ls -l "$out"/*/
