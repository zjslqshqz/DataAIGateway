#!/bin/sh
# 版本一致性校验：发布 PR / 版本文件变更时运行。
set -e

VERSION=$(sed -nE 's/^version = "([0-9]+\.[0-9]+\.[0-9]+)"/\1/p' backend/crates/platform-core/Cargo.toml | head -1)
[ -n "$VERSION" ] || { echo "cannot read platform-core version" >&2; exit 3; }

COUNT=$(grep -h '^version = "' backend/crates/*/Cargo.toml | grep -c "\"$VERSION\"")
[ "$COUNT" -eq 9 ] || { echo "expected 9 crates at $VERSION, got $COUNT" >&2; exit 3; }

LOCK_COUNT=$(grep -A1 '^name = "platform-' backend/Cargo.lock | grep -c "^version = \"$VERSION\"")
[ "$LOCK_COUNT" -eq 9 ] || { echo "Cargo.lock: expected 9 platform-* at $VERSION, got $LOCK_COUNT" >&2; exit 3; }

grep -q "\"version\": \"$VERSION\"" frontend/package.json || { echo "frontend/package.json version mismatch" >&2; exit 3; }
grep -q "^appVersion: \"$VERSION\"" deploy/helm/dataaigateway/Chart.yaml || { echo "Chart appVersion mismatch" >&2; exit 3; }

# lock 与 manifest 必须一致（不解析依赖，不需要 registry）
cargo metadata --manifest-path backend/Cargo.toml --locked --no-deps --format-version 1 >/dev/null
echo "release versions OK: $VERSION"
