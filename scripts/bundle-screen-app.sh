#!/bin/sh
# macOS 원격 제어 도우미 앱(thuminal-screen.app)을 만든다. scripts/prepare-sidecars.sh 가 부른다.
# 사용법: scripts/bundle-screen-app.sh <thuminal-screen 실행 파일> <만들 폴더> [debug|release]
#
# 화면 기록 · 손쉬운 사용 권한(TCC)은 "번들 id + 서명한 인증서" 에 붙는다. 그래서 실행 파일만 두지 않고 고정 번들 id 의 앱에 넣어
# thuminal.app 과 같은 인증서로 서명한다. 앱을 업데이트하거나 데이터 폴더로 복사해도 id 와 인증서가 같아 권한이 이어진다.
# 인증서가 없으면 ad-hoc 으로 서명한다. 돌기는 하지만 실행 파일이 바뀔 때마다 macOS 가 권한을 다시 묻는다.
# 개발 빌드는 번들 id 를 따로 써서 설치본의 권한과 섞이지 않게 한다.
set -eu
bin="$1"
app="$2/thuminal-screen.app"
profile="${3:-release}"
root="$(cd "$(dirname "$0")/.." && pwd)"
version="$(sed -n 's/^  "version": "\(.*\)",/\1/p' "$root/apps/desktop/src-tauri/tauri.conf.json" | head -1)"
if [ -n "${THUMINAL_EDITION-}" ]; then
  id=dev.thuminal.screen.test
  name="thuminal test 원격 제어"
elif [ "$profile" = release ]; then
  id=dev.thuminal.screen
  name="thuminal 원격 제어"
else
  id=dev.thuminal.screen.dev
  name="thuminal 원격 제어 dev"
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/thuminal-screen"
cp "$root/apps/desktop/src-tauri/icons/icon.icns" "$app/Contents/Resources/icon.icns"
# Finder · 시스템 설정은 CFBundleDisplayName 이 파일 이름과 같을 때만 번역한 이름을 보인다. 그래서 여기는 파일 이름을 쓰고
# 보일 이름은 lproj 에 둔다. 폴더 설명은 파일을 처음 받을 때 뜨는 macOS 권한 창에 보인다. LSUIElement: 도우미는 Dock 에 보이지 않는다. 보는 창은 스스로 보통 앱으로 바꾼다
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$id</string>
  <key>CFBundleName</key><string>thuminal-screen</string>
  <key>CFBundleDisplayName</key><string>thuminal-screen</string>
  <key>LSHasLocalizedDisplayName</key><true/>
  <key>CFBundleDevelopmentRegion</key><string>ko</string>
  <key>CFBundleExecutable</key><string>thuminal-screen</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSDownloadsFolderUsageDescription</key><string>원격 제어 창에 끌어 놓은 파일을 다운로드 폴더에 저장해요</string>
  <key>NSDesktopFolderUsageDescription</key><string>원격 제어 창에 끌어 놓은 파일을 데스크탑에 저장해요</string>
</dict>
</plist>
PLIST
for lang in ko en; do
  mkdir -p "$app/Contents/Resources/$lang.lproj"
  printf '"CFBundleName" = "%s";\n"CFBundleDisplayName" = "%s";\n' "$name" "$name" > "$app/Contents/Resources/$lang.lproj/InfoPlist.strings"
done

identity="${APPLE_SIGNING_IDENTITY-}"
if [ -z "$identity" ] && security find-certificate -c "thuminal codesign" >/dev/null 2>&1; then
  identity="thuminal codesign"
fi
[ "$identity" != - ] || identity=
if [ -n "$identity" ] && ! codesign --force --sign "$identity" "$app"; then
  # 개발 중에는 키체인이 잠겨 있어도 빌드는 되게 한다. 설치본은 서명이 달라지면 권한이 끊기므로 멈춘다
  [ "$profile" != release ] || exit 1
  identity=
fi
if [ -z "$identity" ]; then
  echo "원격 제어 도우미를 ad-hoc 으로 서명한다. 실행 파일이 바뀌면 화면 기록 · 손쉬운 사용 권한을 다시 줘야 한다 (scripts/make-codesign-cert.sh)" >&2
  codesign --force --sign - "$app"
fi
echo "만듦: $app"
