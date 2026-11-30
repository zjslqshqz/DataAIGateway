#!/usr/bin/env bash
# 门禁自测：证明 PreToolUse(Bash) 拦得住该拦的、放得过该放的（§13）。
# 用法：bash .codebuddy/hooks/selftest.sh
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
GUARD="$ROOT/.codebuddy/hooks/guard_git.py"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

git init -q -b main "$TMP/main-repo"
git init -q -b feat "$TMP/feat-repo"
printf '## 变更\n改了 X\n\n## 验证\n- cargo test -p platform-gateway（52 passed）\n' > "$TMP/body-ok.md"
printf '## 变更\n改了 X\n' > "$TMP/body-bad.md"

pass=0
fail=0

payload() { # cwd command -> JSON on stdout
  python3 -c 'import json,sys;print(json.dumps({"tool_name":"Bash","cwd":sys.argv[1],"tool_input":{"command":sys.argv[2]}}))' "$1" "$2"
}

check() { # name want cwd command [skip_guard]
  local name="$1" want="$2" cwd="$3" cmd="$4" skip="${5:-}"
  local got
  if [ "$skip" = "skip" ]; then
    payload "$cwd" "$cmd" | CODEBUDDY_SKIP_GUARD=1 python3 "$GUARD" >/dev/null 2>&1
  else
    payload "$cwd" "$cmd" | python3 "$GUARD" >/dev/null 2>&1
  fi
  got=$?
  if [ "$got" = "$want" ]; then
    pass=$((pass + 1)); printf 'PASS  %-46s exit=%s\n' "$name" "$got"
  else
    fail=$((fail + 1)); printf 'FAIL  %-46s exit=%s (want %s)\n' "$name" "$got" "$want"
  fi
}

check "无关命令放行"                  0 "$TMP/feat-repo" "echo hi"
check "特性分支提交放行"              0 "$TMP/feat-repo" "git commit -m 'feat: x'"
check "main 上提交被拦"               2 "$TMP/main-repo" "git commit -m 'wip'"
check "main 上 --no-verify 被拦"      2 "$TMP/main-repo" "git commit --no-verify -m x"
check "特性分支 --no-verify 被拦"     2 "$TMP/feat-repo" "git commit --no-verify -m x"
check "推 main 被拦"                  2 "$TMP/feat-repo" "git push origin main"
check "refspec 推到 main 被拦"        2 "$TMP/feat-repo" "git push origin feat:main"
check "HEAD:refs/heads/main 被拦"     2 "$TMP/feat-repo" "git push origin HEAD:refs/heads/main"
check "强推被拦"                      2 "$TMP/feat-repo" "git push --force origin feat"
check "force-with-lease 被拦"         2 "$TMP/feat-repo" "git push --force-with-lease origin feat"
check "推特性分支放行"                0 "$TMP/feat-repo" "git push -u origin feat"
check "git -C 形式同样生效"           2 "$TMP/feat-repo" "git -C . push origin main"
check "PR 无 body 被拦"               2 "$TMP/feat-repo" "cnb pulls post-pull --repo o/r --title t"
check "PR body 无验证小节被拦"        2 "$TMP/feat-repo" "cnb pulls post-pull --repo o/r --title t --body-file $TMP/body-bad.md"
check "PR body 带验证小节放行"        0 "$TMP/feat-repo" "cnb pulls post-pull --repo o/r --title t --body-file $TMP/body-ok.md"
# worktree / cd 场景（2026-10-28 修复）：hook 看到的 cwd 是工具的固定工作目录，
# 不会随命令里的 `cd` 变化。并行 worktree 里提交曾被误判成「在主检出提交」。
git -C "$TMP/main-repo" -c commit.gpgsign=false -c user.email=guard@example.test \
  -c user.name=guard commit -q --allow-empty -m init
git -C "$TMP/main-repo" worktree add -q -b feat-wt "$TMP/wt-feat"
# 守卫：worktree 没建起来时后续用例会「因目录不存在而回退到主检出」假放行，
# 所以这里直接判定 Setup 失败，不允许静默降级。
wt_branch="$(git -C "$TMP/wt-feat" symbolic-ref --short HEAD 2>/dev/null || echo MISSING)"
if [ "$wt_branch" != "feat-wt" ]; then
  fail=$((fail + 1))
  printf 'FAIL  %-46s worktree setup failed (branch=%s)\n' "worktree 场景前置条件" "$wt_branch"
fi
check "cd 到特性分支目录后提交放行"    0 "$TMP/main-repo" "cd $TMP/feat-repo && git commit -m x"
check "git -C 指向特性分支放行"        0 "$TMP/main-repo" "git -C $TMP/feat-repo commit -m x"
check "worktree(特性分支)内提交放行"   0 "$TMP/main-repo" "cd $TMP/wt-feat && git commit -m x"
check "worktree 内 git -C 提交放行"    0 "$TMP/main-repo" "git -C $TMP/wt-feat commit -m x"
check "cd 回 main 目录提交仍被拦"      2 "$TMP/feat-repo" "cd $TMP/main-repo && git commit -m x"
check "cd 到特性目录仍拦 push main"    2 "$TMP/main-repo" "cd $TMP/feat-repo && git push origin main"

check "逃生开关放行"                  0 "$TMP/main-repo" "git push origin main" skip

# --- SessionStart hook：开工门禁 + 项目技能注入（§13） ---
HOOK="$ROOT/.codebuddy/hooks/session-conventions.sh"
hpass=0
hfail=0
expect_contains() { # name text needle
  local name="$1" text="$2" needle="$3"
  if printf '%s' "$text" | grep -qF -- "$needle"; then
    hpass=$((hpass + 1)); printf 'PASS  %-46s contains=%s\n' "$name" "$needle"
  else
    hfail=$((hfail + 1)); printf 'FAIL  %-46s missing=%s\n' "$name" "$needle"
  fi
}

hook_out="$(bash "$HOOK" --plain 2>&1)"
if [ $? -eq 0 ]; then
  hpass=$((hpass + 1)); printf 'PASS  %-46s exit=0\n' "hook --plain 退出码"
else
  hfail=$((hfail + 1)); printf 'FAIL  %-46s exit!=0\n' "hook --plain 退出码"
fi
expect_contains "注入开工门禁" "$hook_out" "[开工门禁]"
expect_contains "注入机械门禁说明" "$hook_out" "PreToolUse(Bash)"

mkdir -p "$TMP/hook-skills/demo-skill" "$TMP/hook-skills/plain-skill"
printf -- '---\nname: demo-skill\ndescription: 演示技能描述\n---\n# Demo\n' \
  >"$TMP/hook-skills/demo-skill/SKILL.md"
printf '# 标题兜底\n正文\n' >"$TMP/hook-skills/plain-skill/SKILL.md"
sk_out="$(QODER_SKILLS_DIR="$TMP/hook-skills" bash "$HOOK" --plain 2>&1)"
expect_contains "技能 frontmatter 描述" "$sk_out" "demo-skill：演示技能描述"
expect_contains "技能标题兜底" "$sk_out" "plain-skill：标题兜底"
expect_contains "技能计数" "$sk_out" "项目技能（共 2 个"

miss_out="$(QODER_SKILLS_DIR="$TMP/no-such-skills" bash "$HOOK" --plain 2>&1)"
expect_contains "无技能目录提示" "$miss_out" "未发现项目技能"

if command -v jq >/dev/null 2>&1 || command -v python3 >/dev/null 2>&1; then
  json_out="$(QODER_PROJECT_DIR="$ROOT" CODEBUDDY_PROJECT_DIR= bash "$HOOK" 2>&1)"
  expect_contains "Qoder JSON hookEventName" "$json_out" '"hookEventName"'
  expect_contains "Qoder JSON additionalContext" "$json_out" '"additionalContext"'
  if command -v python3 >/dev/null 2>&1 \
    && printf '%s' "$json_out" | python3 -c 'import json,sys; json.load(sys.stdin)' 2>/dev/null; then
    hpass=$((hpass + 1)); printf 'PASS  %-46s\n' "Qoder JSON 可解析"
  elif command -v jq >/dev/null 2>&1 && printf '%s' "$json_out" | jq -e . >/dev/null 2>&1; then
    hpass=$((hpass + 1)); printf 'PASS  %-46s\n' "Qoder JSON 可解析"
  else
    hfail=$((hfail + 1)); printf 'FAIL  %-46s\n' "Qoder JSON 可解析"
  fi
else
  printf 'SKIP  %-46s jq/python3 均不可用\n' "Qoder JSON 可解析"
fi

printf '\n%s passed, %s failed\n' "$((pass + hpass))" "$((fail + hfail))"
[ "$((fail + hfail))" -eq 0 ]
