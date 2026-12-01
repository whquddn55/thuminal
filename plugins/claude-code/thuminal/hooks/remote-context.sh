#!/bin/sh
# 앱에 등록한 다른 컴퓨터가 있으면 `thuminal --host` 쓰는 법을 SessionStart 문맥에 넣는다.
cat >/dev/null 2>&1
if [ -z "$THUMINAL_CLI" ] || [ ! -x "$THUMINAL_CLI" ]; then
  exit 0
fi
"$THUMINAL_CLI" agent context 2>/dev/null || true
exit 0
