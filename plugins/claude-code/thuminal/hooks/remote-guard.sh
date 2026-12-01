#!/bin/sh
# Bash 명령이 ssh · scp 처럼 다른 컴퓨터에 붙으면 막고 `thuminal --host` 를 쓰라고 알린다 (PreToolUse).
# thuminal 세션 밖이거나 CLI 가 없으면 아무것도 하지 않는다. 막을 때만 표준 출력에 거절 JSON 을 쓴다.
if [ -z "$THUMINAL_CLI" ] || [ ! -x "$THUMINAL_CLI" ]; then
  cat >/dev/null 2>&1
  exit 0
fi
"$THUMINAL_CLI" agent guard 2>/dev/null || true
exit 0
