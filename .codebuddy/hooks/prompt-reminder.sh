#!/usr/bin/env bash
# UserPromptSubmit hook：长会话漂移提醒，同一会话最多每 30 分钟一次（§13）。
set -u
input="$(cat)"
sid="$(printf '%s' "$input" | python3 -c 'import json,sys;print(json.load(sys.stdin).get("session_id",""))' 2>/dev/null)"
stamp_dir="${TMPDIR:-/tmp}"
stamp="$stamp_dir/codebuddy-conventions-${sid:-global}.stamp"
now="$(date +%s)"
if [ -f "$stamp" ] && [ "$((now - $(cat "$stamp" 2>/dev/null || echo 0)))" -lt 1800 ]; then
  exit 0
fi
printf '%s' "$now" > "$stamp" 2>/dev/null || true
cat <<'TXT'
[规范提醒] 分支+PR（禁直推 main）· 契约先行 · 阻断类改动带反向用例 · 交付附真实命令输出 · 等待固定 30s。
完整清单见 CODEBUDDY.md §1；验证矩阵见 docs/team-collaboration.md §10.2。
TXT
