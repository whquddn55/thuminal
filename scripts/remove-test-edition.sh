#!/bin/sh
# macOS · Linux 의 테스트판(thuminal test)을 끄고 데이터 · 권한까지 지운다. 설치본(thuminal)은 건드리지 않는다.
# 사용법: scripts/remove-test-edition.sh <테스트판 앱을 둔 폴더>   (그 폴더도 지운다)
set -eu
dir="${1:?테스트판을 둔 폴더를 줘야 한다}"
[ -e "$dir/thuminal test.app" ] || [ -e "$dir/thuminal-test.AppImage" ] || { echo "$dir 에 테스트판이 없다" >&2; exit 1; }
lib="$HOME/Library"
if [ "$(uname)" = Darwin ]; then data="$lib/Application Support/thuminal-test"; else data="${XDG_DATA_HOME:-$HOME/.local/share}/thuminal-test"; fi
pkill -f "$dir/thuminal" || true
pkill -f "$data/" || true
sleep 2
rm -rf "$data" "$dir"
if [ "$(uname)" = Darwin ]; then
  for id in dev.thuminal.app.test dev.thuminal.screen.test; do
    tccutil reset All "$id" >/dev/null 2>&1 || true
    defaults delete "$id" >/dev/null 2>&1 || true
    rm -rf "$lib/WebKit/$id" "$lib/Caches/$id" "$lib/HTTPStorages/$id" "$lib/HTTPStorages/$id.binarycookies" "$lib/Saved Application State/$id.savedState" "$lib/Application Support/$id" "$lib/Preferences/$id.plist" "$lib/Logs/$id"
  done
else
  rm -rf "${XDG_DATA_HOME:-$HOME/.local/share}/dev.thuminal.app.test" "${XDG_CACHE_HOME:-$HOME/.cache}/dev.thuminal.app.test" "${XDG_CONFIG_HOME:-$HOME/.config}/dev.thuminal.app.test"
fi
echo "지웠다"
