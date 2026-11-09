# CI 调教手册（CNB）

> 版本：2026-11-06 · 适用：`.cnb.yml` / `.cnb/web_trigger.yml` / `deploy/ci/**` 的修改
> 目的：把本仓在 CNB 上已验证的条件机制、发布链路与排查方式集中在一处，避免重复踩坑。
> 关联：`docs/release-runbook.md`、`docs/team-collaboration.md §10`、`docs/progress.md §7 #99/#100`。

## 1. 结论速查

| 需求 | 可用机制 | 本仓验证 |
|---|---|---|
| 只在某些文件变更时跑作业 | `ifModify`（支持 `!` 排除 glob） | 已验证（#277） |
| 发布 PR 跳过重作业 | `ifModify` 排除版本文件 + stage 级 `if` 标记文件 | 实测 27s |
| 源分支更新则跳过当前 Job | `skipIfModify: true`（仅 Job） | 既有用法 |
| 按 Job 级 `if` 读 PR 标题 / `git diff` 决定是否执行 | **不要用** | 实测未生效（#271/#273） |
| `[ci skip]` 跳过 PR 流水线 | **不适用**，只对 push / commit.add / branch.create | 官方文档明确 |
| PR 全跳过（2026-11-09 起，配额耗尽） | 注释 `main.pull_request` 整段 | 本地验证，见 `docs/ci-local-verification.md` |

## 2. CNB 条件机制（按可靠性排序）

### 2.1 `ifModify`（首选）

- 语法：glob 字符串或数组；`**` 匹配多级目录，`!` / `!(...)` 表示排除。
- 语义：**变更集合中只要有一个文件命中（正向且未被排除）就执行**；全部文件都被排除时跳过。
- PR 事件支持变更统计，因此适合“发布 PR 只改版本文件”的场景：

```yaml
      ifModify:
        - frontend/**
        - "!(frontend/package.json)"   # 只改版本号 -> 不命中 -> 跳过
```

- 实测（#277）：发布 PR 上 `frontend-ci` / `e2e-ci` / `coverage-ci` 均为 `skipped`。
- 注意：它不能表达“本次 PR 只改了 X”这种全量判断；需要“只有版本文件”时，用排除 glob 让所有版本文件都不命中，效果等价于跳过。
- 新建分支的 `push` 没有 diff 基准，`ifModify` 会被忽略（官方限制）。

### 2.2 `skipIfModify`（易误解）

- 仅 Job 层，Boolean；判断的是**源分支是否已被新提交更新**，不是文件路径。
- 本仓用于避免同一 PR 连续 push 时并行跑多条全量流水线；不要拿它做路径过滤。

### 2.3 Stage 级 `if`（可用，用于“秒退”）

- Stage / Job 都支持 `if`：一段 shell，**退出码 0 才执行**。
- 与 `ifModify` 同层是 **OR**：已有 `ifModify` 的 Job 再叠 `if` **不能**实现跳过（`ifModify` 命中仍会跑）。
- 已验证可行的用法：第一个 stage 写标记文件，后续重阶段用 stage 级 `if` 判断文件：

```yaml
      stages:
        - name: release-skip check
          image: alpine:3.20
          script: |
            set -eu
            case "$CNB_PULL_REQUEST_TITLE$CNB_COMMIT_MESSAGE_TITLE" in
              *"chore(release): v"*) touch .release-skip ;;
            esac
        - name: fmt
          if: |
            [ ! -f .release-skip ]
          script: cargo fmt --all --check
```

- 实测（#277）：发布 PR 的 `backend-ci` **15.2s** 结束（只跑第一个 stage），普通 PR 不受影响。

### 2.4 Job 级 `if`（本仓不可用）

- 曾把 5 个重作业改成 Job 级 `if`，在临时版本 PR 上实测 **仍全部执行**（#271 / #273 / #274）；
- `CNB_PULL_REQUEST_TITLE`、`CNB_PULL_REQUEST_TARGET_SHA`、`git diff` 在 Job `if` 环境里都取不到；
- 已回滚（#275）。**结论：不要用 Job 级 `if` 做路径或标题判断。**

### 2.5 `[ci skip]`

- 仅在 `push` / `commit.add` / `branch.create` 生效；**PR 事件无效**。
- 发布 PR 不能靠它跳过 CI。

## 3. 发布 PR 的降载（当前实现）

| 作业 | 发布 PR 行为 | 机制 |
|---|---|---|
| `frontend-ci` | skipped | `ifModify` 排除 `frontend/package.json` |
| `e2e-ci` | skipped | `ifModify` 排除 4 个版本载体 |
| `coverage-ci` | skipped | `ifModify` 排除 `Cargo.lock` / crate `Cargo.toml` |
| `backend-ci` | success 约 15s | 首 stage 写 `.release-skip`，8 个重阶段 stage `if` 跳过 |
| `security-ci` | success 约 27s | 保留（`Cargo.lock` 依赖审计） |
| `release-ci` | success 约 4s | 版本一致性 + `cargo metadata --locked` |

- 发布 PR 总耗时从约 10 分钟降到约 27 秒（security 占大头）。
- `backend-ci` 不能整作业跳过：它是唯一验证 `Cargo.lock` 与工作区编译的作业；用 stage 标记秒退，普通 PR 仍全跑。

### 3.1 云 CI 停用期（2026-11-09 起）

- **状态**：CNB 配额耗尽，`.cnb.yml` 的 `main.pull_request` 整段已注释；PR 不触发任何云 CI。`pull_request.merged` 自动打 tag、`$.tag_push` 发布与 `web_trigger_release` 按钮保持不变。
- **本地替代**：按 `docs/ci-local-verification.md` 执行；PR body 必带真实命令与输出（`## 验证`）。
- **本仓实测（2026-11-09）**：YAML 解析 + `bash -n`（14 个 stage script）、`sh -n`（4 个 `deploy/ci/*.sh`）、docs sanity、两份 compose config 均通过；详见该文档 §3。
- **恢复**：删除注释块每行开头的 `# `（保留缩进），回改本文、`team-collaboration §10.5`、`progress §7 #101`，再用普通代码 PR 复验流水线。

## 4. 页面发布按钮与自动 tag

- 按钮：`.cnb/web_trigger.yml`（仅 `main`、master 可见，输入 `version`，不带 `v`）。
- 事件：`.cnb.yml` `main.web_trigger_release`：
  1. `deploy/ci/release-prepare.sh` 对齐 9 个 `Cargo.toml` / `Cargo.lock` / `frontend/package.json` / Helm `appVersion`；
  2. 推 `release/vX`；
  3. `cnbcool/cnb-cli` 开 PR，标题固定 `chore(release): vX`。
- 合并后 `main.pull_request.merged` 触发 `deploy/ci/release-tag.sh`：标题匹配才打 tag，已存在则幂等跳过。
- tag 构建通过 `--build-arg PLATFORM_BUILD_VERSION=<tag 去掉 v>` 注入版本。

## 5. 构建期版本注入

- `platform-core::BUILD_VERSION`：优先 `option_env!("PLATFORM_BUILD_VERSION")`，空串回退 crate 版本。
- Dockerfile：`ARG` 放 stage 顶部，`ENV` 放**依赖缓存层之后、最终 cargo build 之前**，避免每个 tag 重建依赖。
- 只有 tag 构建传 build-arg；PR 的 `image-build-ci` 不传（否则会把分支名写进 build_version，并破坏缓存）。
- Rust 1.94 的 const 里不能 `match` 字符串：`Some("")` 会报 `cannot match on str in constants`；用 `if version.is_empty()`。

## 6. 排查与取证

```bash
# 1) 看每个流水线状态（含 skipped 与耗时）
cnb pulls list-pull-commit-statuses --repo scduan/DataAIGateway --number <PR>

# 2) 取某个失败 pipeline 的 build id（URL 里的 cnb-xxx 就是 SN）
cnb pulls list-pull-commit-statuses ... | grep backend-ci

# 3) 下载 runner 日志（pipelineId = <SN>-<序号>）
cnb build build-runner-download-log --repo scduan/DataAIGateway --pipelineId cnb-xxx-001
# 返回 /tmp/cnb-api/xxx.bin，直接 grep：
grep -nE "error|FAILED|TimeoutError|at /workspace" /tmp/cnb-api/xxx.bin
```

- YAML 本地校验：用 `yaml.safe_load` 读取 `.cnb.yml`（容器可用 `python:3.12-slim` + `pip install pyyaml`）。
- 脚本：`sh -n deploy/ci/*.sh`。
- `cnb-config-ci` 会校验 `.cnb.yml` 结构与全部 stage 的 `bash -n`，是 PR 的第一道门。

## 7. 修改 CI 的验证清单

1. 分支 + PR（禁直推 main）；
2. `PyYAML` 解析 + `sh -n`；
3. 用**临时版本-only PR**（标题 `chore(release): v9.9.9`）验证 skip 行为，验证后关闭 PR、删除分支，不产生 tag；
4. 检查 `skipped` 列表与耗时，确认普通代码 PR 仍全跑；
5. 更新 `docs/release-runbook.md` 与 `docs/progress.md`；
6. 清理临时 worktree / 分支 / 本地 `.cargo-cache`。

> **2026-11-09 起停用期**：第 3–4 步（临时 PR 验证 skip 行为）无法执行；恢复云 CI 后用普通代码 PR 复验。

## 8. 踩坑清单

1. **Job 级 `if` 不可靠**：本仓实测不生效，别用；用 `ifModify` 或 stage 级 `if`。
2. **`if` 与 `ifModify` 是 OR**：叠加不能实现“跳过”。
3. **`skipIfModify` 不是路径过滤**：它看源分支是否更新。
4. **`[ci skip]` 对 PR 无效**。
5. **`ifModify` 的 `!` 排除**可以用；但不要指望它做“全量都在排除集”的显式语义，按“无命中即跳过”理解。
6. **build-arg 位置**：ENV 放错层会让每个 tag 重建依赖，或让 PR 构建带上分支名。
7. **const 匹配字符串**：Rust 1.94 不支持，改用 `is_empty()`。
8. **E2E 选择器**：antd tags 下拉按 `Escape` 会连抽屉一起关；筛选后要点“搜索”才发请求；按钮加 `data-testid` 比 `getByRole` 稳。

## 9. 引用索引

| 内容 | 位置 |
|---|---|
| 流水线定义 | `.cnb.yml`（`backend-ci` / `release-ci` / `web_trigger_release` / `pull_request.merged` / `tag_push`） |
| 发布脚本 | `deploy/ci/release-prepare.sh`、`release-tag.sh`、`release-check.sh` |
| 发布流程 | `docs/release-runbook.md` §3–§4 |
| 进度记录 | `docs/progress.md §7 #94 / #99 / #100 / #101` |
| 本地 CI 停用期流程与记录 | `docs/ci-local-verification.md` |
| CNB 文档 | `https://docs.cnb.cool/zh/build/trigger-rule.md`、`/zh/build/grammar.md`、`/zh/build/web-trigger.md`、`/zh/build/skip-pipeline.md`、`/zh/build/build-in-env.md`、`/zh/develops/cnb-cli.md` |

## 10. 变更记录

- 2026-11-06 首版：记录 Job `if` 失效、`ifModify` 排除、stage 标记秒退、发布按钮/build-arg 与排查命令。
- 2026-11-09：CNB 配额耗尽，`main.pull_request` 整段注释；PR 改本地验证，流程与首批结果见 `docs/ci-local-verification.md`。
