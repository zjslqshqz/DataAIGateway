#!/usr/bin/env bash
# SessionStart hook：把开工清单与项目技能清单注入会话上下文（§13）。
# 技能来源：${QODER_SKILLS_DIR:-${CODEBUDDY_SKILLS_DIR:-<repo>/.codebuddy/skills}}/<slug>/SKILL.md
# 自检：bash .codebuddy/hooks/session-conventions.sh --plain
# 输出协议：CodeBuddy（CODEBUDDY_PROJECT_DIR，无 QODER_PROJECT_DIR）输出纯文本；
#           Qoder 输出 hookSpecificOutput JSON（无 jq 时用 python3，再退纯文本）。
set -uo pipefail

root="${QODER_PROJECT_DIR:-${CODEBUDDY_PROJECT_DIR:-}}"
if [ -z "$root" ]; then
    root="$(cd "$(dirname "$0")/../.." && pwd)"
fi
skills_dir="${QODER_SKILLS_DIR:-${CODEBUDDY_SKILLS_DIR:-$root/.codebuddy/skills}}"

context="$(cat <<'TXT'
[开工门禁] 本仓有强制规范，动代码前先完成 CODEBUDDY.md §1：
1) 读 docs/team-collaboration.md §2/§3/§9/§10
2) 读 docs/interfaces.md §14.1 + 本次任务对应契约小节（改契约先冻结）
3) 读 docs/progress.md §7「已知限制与未完成」，任务里「XX 已就绪」先核实
4) 回报：已读 + 本次适用的 3 条硬约束 + 文件范围

硬约束：分支+PR（禁直推 main / 禁强推）· 一 PR 一主题 · 阻断类改动必须有反向用例 ·
交付=落盘+真实命令输出 · 等待固定 30s 且有上限。
机械门禁：PreToolUse(Bash) 会拦直推 main / 强推 / --no-verify / 缺「验证」的 PR。
TXT
)"

# 扫描 <skills_dir>/<slug>/SKILL.md，按 slug 去重；描述取 frontmatter 的 description，
# 缺失时退回首个标题，再缺省「（无描述）」。
skills=""
count=0
seen=""
if [ -d "$skills_dir" ]; then
    while IFS= read -r skill_md; do
        [ -f "$skill_md" ] || continue
        skill="$(basename "$(dirname "$skill_md")")"
        case " $seen " in
            *" $skill "*) continue ;;
        esac

        desc="$(awk '
            /^---[[:space:]]*$/ { fence++; next }
            fence == 1 && /^description:/ {
                sub(/^description:[[:space:]]*/, "")
                print
                exit
            }
        ' "$skill_md")"
        if [ -z "$desc" ]; then
            desc="$(grep -m1 '^#[[:space:]]' "$skill_md" | sed 's/^#[[:space:]]*//')"
        fi
        [ -n "$desc" ] || desc="（无描述）"

        skills+="- ${skill}：${desc}"$'\n'
        seen="$seen $skill"
        count=$((count + 1))
    done < <(find "$skills_dir" -mindepth 2 -maxdepth 2 -name SKILL.md -print 2>/dev/null | sort)
fi

if [ "$count" -gt 0 ]; then
    context+=$'\n'"项目技能（共 ${count} 个；需要时用 Skill 工具按名称调用）："$'\n'"${skills}"
else
    context+=$'\n'"未发现项目技能：${skills_dir}"$'\n'
fi

if [ "${1:-}" = "--plain" ] || { [ -z "${QODER_PROJECT_DIR:-}" ] && [ -n "${CODEBUDDY_PROJECT_DIR:-}" ]; }; then
    printf '%s\n' "$context"
    exit 0
fi

if command -v jq >/dev/null 2>&1; then
    printf '%s' "$context" | jq -Rs '{hookSpecificOutput:{hookEventName:"SessionStart",additionalContext:.}}'
elif command -v python3 >/dev/null 2>&1; then
    printf '%s' "$context" | python3 -c 'import json,sys; print(json.dumps({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":sys.stdin.read()}}))'
else
    printf '%s\n' "$context"
fi
