#!/bin/sh
# Job 级门禁：exit 0 = 执行，1 = 跳过。
# 发布 PR（标题 chore(release): vX）由 bot 创建，版本号是唯一变更，跳过重作业。
set -e

SCOPE=$1

case "$CNB_PULL_REQUEST_TITLE" in
  "chore(release): v"*) echo "release PR -> skip $SCOPE"; exit 1 ;;
esac

TARGET=$CNB_PULL_REQUEST_TARGET_SHA
COMMIT=$CNB_COMMIT
[ -n "$TARGET" ] && [ -n "$COMMIT" ] || exit 0

CHANGED=$(git diff --name-only "$TARGET...$COMMIT" 2>/dev/null) || exit 0
[ -n "$CHANGED" ] || exit 0

# 版本-only：变更文件全部是版本载体，且确实改了 crate 的 version 行。
# 仅改 Cargo.lock 的依赖升级不算（没有 version 行变化），仍按路径执行。
OTHERS=$(printf '%s\n' "$CHANGED" | grep -vE '^(backend/Cargo\.lock|backend/crates/[^/]+/Cargo\.toml|frontend/package\.json|deploy/helm/dataaigateway/Chart\.yaml)$' || true)
if [ -z "$OTHERS" ] && git diff "$TARGET...$COMMIT" -- 'backend/crates/*/Cargo.toml' 2>/dev/null | grep -qE '^[+-]version = '; then
  echo "version-only PR -> skip $SCOPE"
  exit 1
fi

case "$SCOPE" in
  backend) PATTERN='^(backend/|config/|fixtures/|deploy/ci/)' ;;
  frontend) PATTERN='^frontend/' ;;
  e2e) PATTERN='^(backend/|frontend/|config/)' ;;
  coverage) PATTERN='^backend/' ;;
  security) PATTERN='(^|/)(Cargo\.toml|Cargo\.lock)$|^backend/\.cargo/audit\.toml$|^frontend/pnpm-lock\.yaml$|^deploy/|^\.trivyignore\.yaml$' ;;
  *) echo "unknown scope $SCOPE"; exit 0 ;;
esac

printf '%s\n' "$CHANGED" | grep -qE "$PATTERN"
