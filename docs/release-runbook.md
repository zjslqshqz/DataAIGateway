# 发布链路验证 runbook（tag → 多架构镜像 → manifest → SBOM；版本对齐自动化）

> 适用：`.cnb.yml` 的 `tag_push` 流水线（3 条作业）。版本对齐由页面按钮 + release PR 完成（§3），手工兜底见 §4；CI 条件细节见 `docs/ci-playbook.md`。
> 背景与两次首跑红（v0.1.0 的 trivy 凭据、v0.0.2 的 SBOM `--platform`）见 `progress.md §7 #57`。
> **2026-11-01**：`auto_tag/sync-version` 已移除——它挂在独立事件下，手动推 tag 永不触发（`progress.md §7 #60`）。

## 1. 这条链路做什么

推一个 semver tag（如 `v0.1.1`）后，仓库级 `tag_push` 事件依次执行：

| 顺序 | 作业 | 产物 | 失败即发布失败 |
|---|---|---|---|
| 1 | `release-amd64` | `<image>:<tag>-amd64` + buildcache | 是（含 trivy image 阻断） |
| 2 | `release-arm64` | `<image>:<tag>-arm64` + buildcache | 是 |
| 3 | `release-manifest` | `<image>:<tag>`、`<image>:latest`（多架构 manifest）、`released-image.txt`、两份 CycloneDX SBOM（附件，TTL 30 天） | 是 |

> **2026-10-30 实测（v0.0.3）**：`auto_tag` 是**独立事件**，手动 `git push` 一个 tag **不会**触发它——v0.0.3 只产生了 3 条 `tag_push` 流水线（`pipelineTotalCount=3`），没有任何 `event=auto_tag` 的构建，版本号因此**没有**被对齐。**2026-11-01 处置：移除该作业**，不再保留一条永不执行的流水线；版本对齐按第 4 节手工做。

镜像地址：`${CNB_DOCKER_REGISTRY}/${CNB_REPO_SLUG_LOWERCASE}/app`。

## 2. 发布前

1. `main` 的 PR 全绿（本仓禁止直推 main，tag 必须指向已合并提交）。
2. 记录**当前** `latest` 的 digest（回滚要用）：
   ```bash
   docker buildx imagetools inspect <image>:latest --format '{{.Manifest.Digest}}'
   ```
   没有 `latest`（首次发布）时记「无」。

## 3. 页面按钮发布（推荐）

在仓库「代码 → main 分支详情页」点 **发布新版本**（`.cnb/web_trigger.yml`，仅 master 角色可见），输入版本号（不带 `v`，如 `0.0.9`）：

1. `web_trigger_release` 流水线校验 semver / tag 不存在 / 当前在 main；
2. 自动对齐 9 个 `Cargo.toml`、`Cargo.lock`、`frontend/package.json`、Helm `appVersion`，推分支 `release/v0.0.9`；
3. 自动开 PR，标题固定为 `chore(release): v0.0.9`；
4. **评审并合并该 PR**；
5. `pull_request.merged` 检测到 release 标题，读取 crate 版本并创建 / 推送 `v0.0.9`；
6. `tag_push` 构建镜像时注入 `--build-arg PLATFORM_BUILD_VERSION=0.0.9`，运行时 `gateway_status.build_version` 与 tag 一致。

判定点（按顺序，任一不满足即失败）：

1. `release-amd64` 的 `trivy image (blocking)` 绿。
2. `release-arm64` 绿（原生 arm64 节点）。
3. `release-manifest` 的 `await` 两个 key 都在 30m 内到齐。
4. `<tag>` 与 `latest` 指向同一个 **manifest index**，且含 `linux/amd64` + `linux/arm64`。
5. SBOM 两份非空、附件可见；trivy 的 `--platform` 必须与目标架构一致。
6. `gateway_status.build_version` 与 tag 一致（命令见 §4）。

> 按钮依赖 `cnbcool/default-dev-env`（git/sed/awk）与 `cnbcool/cnb-cli`（建 PR）；两者都是 CNB 官方镜像。
>
> 版本同步 PR 通过 `ifModify` 排除版本文件，跳过 `frontend-ci` / `e2e-ci` / `coverage-ci`；`backend-ci` 由首个 `release-skip check` stage 写标记，后续 8 个重阶段全部跳过（job 壳秒退）；`security-ci` 保留（依赖审计）；另跑 `release-ci` 做版本一致性 + `cargo metadata --locked`。

## 4. 手工兜底（按钮不可用时）

```bash
git checkout main && git pull
# 9 个 crate 的 [package].version / Cargo.lock 的 platform-* / frontend/package.json / Helm appVersion
git switch -c release/v0.0.9
# 手工改完后提交
git commit -am "chore(release): v0.0.9"
git push -u origin release/v0.0.9
# 开 PR（title 必须为 chore(release): v0.0.9），合并后由 pull_request.merged 自动打 tag
```

若自动 tag 也失败，可手工：

```bash
git tag -a v0.0.9 -m "release v0.0.9"
git push origin v0.0.9
```

**版本号口径**：`gateway_status.build_version` / 启动日志取 `platform_core::BUILD_VERSION`——优先构建期 `PLATFORM_BUILD_VERSION`（tag 构建自动注入），为空才回退 crate 版本。发布后核对：

```bash
curl -s -H "Authorization: Bearer $KEY" http://<host>:8080/mcp \
  -H 'content-type: application/json' -H 'MCP-Protocol-Version: 2026-07-28' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"gateway_status","arguments":{}}}' \
  | grep -o '"build_version":"[^"]*"'
```

## 5. 回滚

发布是**可回滚但会留下痕迹**的操作：

1. 删除远端 tag：`git push origin :refs/tags/<tag>`（本地 `git tag -d <tag>`）。
2. 制品库里的 `<tag>-amd64` / `<tag>-arm64` / `<tag>` 需在制品库页面删除；buildcache 标签可保留（只是缓存）。
3. `latest` 已被指向新 digest：用第 2 步记录的旧 digest 重新指回
   `docker buildx imagetools create -t <image>:latest <image>@sha256:<旧 digest>`；
   首次发布（原本无 latest）则删除 `latest` 标签。
4. 若第 4 节的版本对齐 PR 已合并：再开一个 revert PR（不要强推）。

## 6. 尚未验证 / 已知缺口

- 真集群拉取多架构镜像（本沙箱无集群）。
- `latest` 的语义是「最近一次 tag 发布」，没有稳定性承诺；生产请固定 digest（`released-image.txt`）。
- 版本对齐由页面按钮 + `pull_request.merged` 自动完成（手工兜底见 §4）；`auto_tag` 已移除，「补跑已有 tag」不会触发对齐。

## 7. 已知失败模式（2026-11-04）

- **`release-manifest` 的 `create and push multi-arch manifest` 失败，日志含**
  `copy sha256:… unexpected EOF`：架构构建默认开启 buildx provenance，推上去的
  `<tag>-amd64` / `<tag>-arm64` 实际是 **OCI index**（镜像 manifest + attestation 子 manifest）；
  制品库对 index 子 manifest 的按 digest 读取不稳定，合成时读子 manifest 失败
  （`cnb-tdc-1k6iudhvg` / `v0.0.4`：重试 3 次仍失败在同一 digest，非瞬时错误）。
  处理：两个架构构建均加 `--provenance=false --sbom=false`（2026-11-04 起），
  让架构 tag 保持**单个 image manifest**，最终 index 只由 `release-manifest` 生成；
  合成步骤另有固定 30s / 最多 3 次重试，兜底真正的瞬时错误。
  历史上缓存导出也因同类限制改用 `image-manifest=true`（见 `.cnb.yml` 注释）。
