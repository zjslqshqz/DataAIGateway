#!/bin/sh
# 版本同步 PR 合并后自动打 tag；非 release PR 直接跳过。
set -e

TITLE=$CNB_PULL_REQUEST_TITLE
case "$TITLE" in
  "chore(release): v"*) ;;
  *) echo "not a release PR: $TITLE"; exit 0 ;;
esac

VERSION=$(sed -nE 's/^version = "([0-9]+\.[0-9]+\.[0-9]+)"/\1/p' backend/crates/platform-core/Cargo.toml | head -1)
[ -n "$VERSION" ] || { echo "cannot read crate version" >&2; exit 3; }
TAG=v$VERSION

if git ls-remote --tags origin "refs/tags/$TAG" | grep -q .; then
  echo "tag $TAG already exists; skipping (idempotent)"
  exit 0
fi

if [ "$DRY_RUN" = "1" ]; then
  echo "would tag $TAG at $(git rev-parse HEAD)"
  exit 0
fi

git config user.name "cnb-release-bot"
git config user.email "cnb-release-bot@users.noreply.github.com"
git tag -a "$TAG" -m "release $TAG"
git push origin "$TAG"
