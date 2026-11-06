#!/bin/sh
# 发布准备：校验版本号 → 批量对齐版本文件 → 推送 release 分支。
# 由 .cnb.yml 的 web_trigger_release 调用；DRY_RUN=1 只改文件并打印 diff。
set -e

VERSION=$(printf '%s' "$1" | sed 's/^v//')
if ! printf '%s' "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then
  echo "invalid version: $1 (expected x.y.z)" >&2
  exit 2
fi

BRANCH=$CNB_BRANCH
if [ "$BRANCH" != "main" ]; then
  echo "release must start from main (got $BRANCH)" >&2
  exit 2
fi

TAG=v$VERSION
RELEASE_BRANCH=release/$TAG
if git ls-remote --tags origin "refs/tags/$TAG" | grep -q .; then
  echo "tag $TAG already exists" >&2
  exit 2
fi
if git ls-remote --heads origin "refs/heads/$RELEASE_BRANCH" | grep -q .; then
  echo "branch $RELEASE_BRANCH already exists" >&2
  exit 2
fi

# 1) Rust crate 版本（9 个）
sed -i -E 's/^version = "[0-9]+\.[0-9]+\.[0-9]+"/version = "'"$VERSION"'"/' backend/crates/*/Cargo.toml
# 2) Cargo.lock 只改 platform-* 包
awk -v v="$VERSION" '
  /^name = "platform-/ { want = 1; print; next }
  want && /^version = / { sub(/"[^"]*"/, "\"" v "\""); want = 0 }
  { print }
' backend/Cargo.lock > backend/Cargo.lock.tmp
mv backend/Cargo.lock.tmp backend/Cargo.lock
# 3) 前端与 Helm
sed -i -E '0,/"version": "[^"]+"/s//"version": "'"$VERSION"'"/' frontend/package.json
sed -i -E 's/^appVersion: "[^"]+"/appVersion: "'"$VERSION"'"/' deploy/helm/dataaigateway/Chart.yaml

COUNT=$(grep -h '^version = "' backend/crates/*/Cargo.toml | grep -c "\"$VERSION\"")
[ "$COUNT" -eq 9 ] || { echo "expected 9 crates at $VERSION, got $COUNT" >&2; exit 3; }
grep -q "\"version\": \"$VERSION\"" frontend/package.json || exit 3
grep -q "^appVersion: \"$VERSION\"" deploy/helm/dataaigateway/Chart.yaml || exit 3

if [ "$DRY_RUN" = "1" ]; then
  git --no-pager diff --stat
  exit 0
fi

git config user.name "cnb-release-bot"
git config user.email "cnb-release-bot@users.noreply.github.com"
git checkout -b "$RELEASE_BRANCH"
git add backend/Cargo.lock backend/crates/*/Cargo.toml frontend/package.json deploy/helm/dataaigateway/Chart.yaml
git commit -m "chore(release): $TAG"
git push origin "$RELEASE_BRANCH"
printf '%s\n' "$VERSION" > release-version.txt

cat > release-pr.md <<EOF
## 变更

- 版本对齐 $TAG：9 个 Rust crate、Cargo.lock、frontend/package.json、Helm appVersion。

## 契约

- 无契约变化。

## 验证

- 由 CI 全量校验；合并后 pull_request.merged 自动创建 $TAG 并触发发布。
EOF
