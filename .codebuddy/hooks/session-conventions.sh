#!/usr/bin/env bash
# SessionStart hook：把开工清单注入上下文（§13）。
# stdout 在 SessionStart 事件下会追加到会话上下文（plain text fallback）。
set -u
cat <<'TXT'
[开工门禁] 本仓有强制规范，动代码前先完成 CODEBUDDY.md §1：
1) 读 docs/team-collaboration.md §2/§3/§9/§10
2) 读 docs/interfaces.md §14.1 + 本次任务对应契约小节（改契约先冻结）
3) 读 docs/progress.md §7「已知限制与未完成」，任务里「XX 已就绪」先核实
4) 回报：已读 + 本次适用的 3 条硬约束 + 文件范围

硬约束：分支+PR（禁直推 main / 禁强推）· 一 PR 一主题 · 阻断类改动必须有反向用例 ·
交付=落盘+真实命令输出 · 等待固定 30s 且有上限。
机械门禁：PreToolUse(Bash) 会拦直推 main / 强推 / --no-verify / 缺「验证」的 PR。
TXT
