# 团队协作规范（DataAIGateway）

> 版本 v1.2 · 2026-10-28（新增 §12 派单/PR 模板、§13 开工门禁：CODEBUDDY.md + hooks） · 维护：开发主管（docs 单一写者）
> 触发起因：本批次出现「任务派发后长时间空转、口令未回、两个重名频道并行、合并遗漏」等问题，
> 特立此规范，防止同类沟通损耗复发。

---

## 0. 一句话原则

**以「可验证产出」为准绳**：每个任务都有唯一 owner、明确的首个可见产出与时限；
发现停滞必须显式上报；任何 owner 变更必须先释放再改派。

---

## 1. 频道与看板（唯一性）

- 一个批次只开 **一个** 频道、一块看板；**禁止重名/复制频道**。
- 历史遗留的重名频道只保留一个（本批两条同名频道 `3e9f97f6…` 与 `0d767bde…`，
  统一使用 `0d767bde…`），另一条**冻结**：不再发消息、不再登记任务。
- 任务只在唯一看板登记，任务 id 全局唯一；发现同一任务重复登记立即合并。

## 2. 任务生命周期（时限）

| 阶段 | 责任 | 时限 | 动作 |
|---|---|---|---|
| 派单 | lead | — | 板上 assign + 频道 @owner；写明「首个可见产出」「验收标准」「文件范围」 |
| **领取** | owner | **≤ 1 回合** | **claim**；无法承接立即回「无法承接 + 原因」交回 lead |
| 进行中 | owner | 每完成子步骤或 **≤ 20 分钟** | 板上/频道留一句状态（在做 / 卡点 / 预计产出） |
| **阻塞** | owner | **立即** | 显式上报卡点与所需帮助，**禁止静默** |
| 完成 | owner | — | 附 **PR 链接 + 关键命令输出**（如 timing），再 complete |
| 回验 | lead/集成 | 合并后 | 回验关键行为，防「合并遗漏」 |

## 3. 单一 owner 与显式释放

- **一个文件任何时刻只有一个 owner**（one file, one owner）。
- 改派 / 收回 owner 前，必须**先 release 并 @ 通知原 owner「停手、勿再改」**，
  再改 assign——否则会出现两个写者互相覆盖（本批 `.cnb.yml` 即发生过一次）。
- 同一文件的两个任务必须**串行**：前一个 complete 后再派下一个。
- **各自在独立工作区**：不要直接改共享的 `/workspace` 主检出；每人用自己的
  **git worktree + 分支**工作，**交付 = 推分支 + 开 PR**。把改动留在共享树上
  （未提交）既不产出、又会与别人的改动互相踩踏——本批 t11/t12/t6 即如此，
  最终由 lead 兜底代打包成 PR #25/#26。

## 4. 最小可见产出优先

- 每个任务先交付「最小可验证产出」（通常是一版可跑的 PR 骨架，或一页可读的结论），再迭代。
- 大改动拆成可并行、**文件互不重叠**的子任务。

## 5. PR 规范

- **一个 PR 一个主题**；禁止 CI + 后端 + 前端大打包（本批 PR #18 即为反例：混装 CI 修复、
  `audit purge`、E3 收尾，评审与回退都变难）。
- 禁止直推 `main`，一律走 PR。

## 6. Lead 巡检职责

- 派单后须在**下一个检查点核对「是否被 claim」**。
- 出现 `open` 未领取、或超过时限无状态 → **催办**；仍无响应则
  **release 并改派或自办**，同时 @ 通知全员。

## 7. 判定「在忙」的标准（反空转）

- 以**产出**为准：**文件写入、commit、PR、板上状态**。
- **不以「文件是否打开」「会话进程是否存活」为准**——本批曾据此误判：
  某工程 worktree 停滞约 3 小时、编辑器残留一个 buffer，被当成「正在工作」。
- 巡检可用证据：`git log` / `stat -c '%y' <file>`（文件 mtime）、
  `cnb pulls list-pulls`、看板 `ChannelTasks action=list`。

## 8. 复现与证据

- 任何结论需附**可复现命令与输出**；CI 相关附 `cnb pulls get-ci-timing`。
- 口头「完成」不算完成，**PR + 证据**才算。

---

## 9. 并发与资源上限（2026-10-27 修订：按 80% 预算动态派发）

> 起因：M8 同时开 4 个组长 + 4 份全量 Docker 编译 + pnpm + PostgreSQL，16 核被抢满，系统和交互明显卡顿。结论不是「固定只能开 3 组」，而是**按当前资源占用动态派发，目标占用 80%、预留 20%**。

### 9.1 资源预算

- 基准资源：**16 vCPU / 32 GiB**（以当前 CNB 沙箱为准）。
- 目标上限：**80%** ⇒ 约 **12.8 vCPU / 25.6 GiB**；预留 20% 给 OS、Agent/UI、网络与突发。
- 任务启动前先估算「权重」，累计不超过 80% 即放行；超过则排队，不等同于固定并发数。
- 线上监控以 `uptime`（1m load）、`free -h`（available）、`docker stats` 为准；负载持续 > 12.8 或 available < 6.4 GiB 时暂停新重型任务。

### 9.2 任务权重（用于调度，不是硬编码并发数）

| 任务类型 | 示例 | CPU 权重 | 内存权重 | 并行建议 |
|---|---|---:|---:|---|
| 轻量 | 文档、静态 review、grep/链接检查、小范围前端改动 | 0.5–1 | 0.5–1 GiB | 可多组填充剩余额度 |
| 中等 | 单 crate `cargo check/test`、单次 `pnpm verify`、YAML/shell 校验 | 2–4 | 4–6 GiB | 按剩余额度动态放行 |
| 重型 | 全 workspace 编译、Docker 镜像构建、真实 PG 集成、全量 e2e | 8 | 12 GiB | 同时最多 1 个；与其它重型串行 |

### 9.3 派发规则（动态）

1. 调度前读取当前占用，计算 `已用 + 新任务权重 ≤ 12.8C / 25.6GiB`。
2. 能放下就放行，**不设固定 3 组上限**；放不下就排队，先放轻量任务填谷。
3. 重型任务（全量编译 / 镜像 / PG / e2e）单独占大头，启动前确认没有其它重型在跑；前端 `pnpm verify` 不与 cargo 并行。
4. 运行中每 5–10 分钟复核一次；接近 80% 时降级：暂停新任务、缩小验证范围、清理临时容器。
5. 组长只做源码 + 静态检查，**不运行 docker / cargo / pnpm / 镜像构建**；统一由集成 owner 串行验证。
6. 共享缓存：复用 `m8-rust:1.94` 与 `.cargo-cache`；不重复拉镜像/编译依赖。
7. 每组独立 git worktree + 分支，禁改共享主检出（§3）；收工删除临时 PG/测试容器，定期 `docker image prune`。

## 10. 统一验证流程（2026-10-27 新增）

### 10.1 四段式

1. **组长自检（commit 前）**：`git diff --check`、改动范围核对、YAML/shell 语法、i18n key 中英一致、无无关文件。
2. **集成验证（协调员串行）**：合并到集成分支后**一次性**跑，不按组重复编译。
3. **PR 门禁**：推送分支 → 开 PR（body 写命令与输出）→ CI 全绿。
4. **合并回验**：合并后核对 `git log` / 关键行为 / 文档基线，再更新 progress。

### 10.2 验证矩阵（最低要求）

| 变更类型 | 最低验证 |
|---|---|
| Rust lib / handler | `cargo fmt --check` + `clippy -D warnings` + `cargo check --workspace --all-targets` + 相关单测 |
| DB / storage / admin | 上述 + 真实 PostgreSQL 16（`TEST_DATABASE_URL`）跑对应 `--test`，并确认用例未静默 skip |
| 前端 | `pnpm verify`（format/lint/stylelint/type-check/build）+ 受影响 e2e |
| CI | YAML 解析 + stage 顺序/清理检查 + PR backend-ci 实跑 |
| Docker / deploy | `docker compose config` + 镜像构建 + 非 root 时 `nginx -t` / 启动冒烟 |
| 文档 / 契约 | 引用路径存在、契约小节存在、消费者测试通过；纯文档 PR 跑 docs-ci（重作业按 §10.4 跳过） |

### 10.3 证据口径

- 每条结论附**可复现命令 + 输出摘要**；CI 附 PR 号 / stage 耗时。
- 单测数、真实 PG 用例数、镜像构建耗时写进 PR；未跑项明确列「未验证」，不得用「应该没问题」代替。
- 发现首跑失败，先修根因再重跑；PR body 记录「首跑失败 → 根因 → 修复 → 复跑绿」。

### 10.4 文档-only PR 的 CI 策略（2026-10-27 新增）

- **纯文档 PR**（仅 `docs/**`、`README.md`、`**/*.md`，且不改 `.cnb.yml` / 代码 / `deploy/**` / `config/**`）：
  - `backend-ci` / `frontend-ci` / `e2e-ci` / `security-ci` / `coverage-ci` / `image-build-ci` 由 `ifModify` 跳过；
  - `docs-ci` 运行轻量检查（合并冲突标记 + 关键文档存在）。
- **混合 PR**：只要触及 `backend/**`、`frontend/**`、`config/**`、`deploy/**`、`docker-compose*.yml`、`.cnb.yml` 任一，对应重作业恢复运行；不允许以「主要是文档」为由跳过。
- **代价**：`docs/interfaces.md` 的契约变更不会触发代码测试，必须由 reviewer 检查消费者；若分支保护要求固定 check，保留 `docs-ci` 作为 required check。
- **本地最低自查**：`git diff --check`、冲突标记、关键文档存在、相对链接指向仓库内文件。
- **观察口径**：纯文档 PR 从「backend 4m + e2e 3m + frontend 1m」降为只跑 docs-ci（约秒级），节省的额度用于并行开发。

## 11. M9 复盘（2026-10-27）

| 现象 | 根因 | 对策 |
|---|---|---|
| 4 组并行时系统卡顿 | 4 份全量 Docker 编译 + pnpm + PG 同时抢 16 核/IO | §9：80% 预算 + 动态派发、重型串行、组长不跑 Docker |
| 各组重复编译、target 互相污染 | 每分支各自 `cargo check`，共享 target 指纹/时序不一致 | 统一集成分支一次性编译；必要时 `touch` 源文件强制重建 |
| `db-tests` 首跑「database system is shutting down」 | `pg_isready` 未带 `-h`，命中初始化临时 Unix socket | 强制 TCP `-h 127.0.0.1` + `psql` 60s 重试 |
| 非 root 镜像首跑缺 `/var/cache/nginx` | Debian trixie 目录布局与旧假设不同 | `mkdir -p` 后再 `chown`；以镜像构建为准 |
| 前端首跑 Prettier 失败 | 组长未跑 pnpm，格式未收口 | §10：PR 前统一 `pnpm verify`，格式问题在集成阶段拦截 |

---

---

## 12. 派单模板（2026-10-28 新增）

> 起因：自动记忆只覆盖「从仓库根启动」的会话；`Agent(...)` 子 agent 与 worktree 会话可能拿不到项目记忆。派单模板是第一道人工门禁，`CODEBUDDY.md` 是随仓库分发的自动门禁，两者必须同时使用。

### 12.1 任务描述（lead → owner，复制即用）

```text
[任务] <一句话目标>
[背景] <为什么做 / 关联契约 §x.y / 关联 dev-plan 编号>
[文件范围] <明确到 crate 或文件；越界即回退>
[首个可见产出] <PR 骨架 / 一页结论 / 通过的用例名>
[验收] <命令 + 期望结果；阻断类改动须写明「去掉改动就变红」的反向用例>
[时限] <检查点>

第一步（阻塞）：先读 CODEBUDDY.md 并回报「已读 + 本次适用的 3 条硬约束 + 文件范围」；
未回报前不得 Write/Edit。任务里「XX 已就绪」属待验证断言，先 `grep` / `ls` 核实（§14.1 #10）。
```

### 12.2 PR 描述模板（`cnb pulls post-pull --body-file`）

```markdown
## 变更
- ...

## 契约
- docs/interfaces.md §x.y（无变更写「无」）

## 验证
- cargo fmt --all --check / clippy -D warnings / 相关 test（贴输出摘要与用例数）
- 反向用例：去掉 <改动> 后 <用例名> 变红（贴前后结果）
- 未跑项明确写「未验证」，不得用「应该没问题」代替

## 风险与回滚
- ...
```

> `PreToolUse(Bash)` 门禁会拒绝不含「验证」小节的 PR（§13）。

## 13. 开工门禁（2026-10-28 新增，机械可执行）

| 层 | 载体 | 行为 |
|---|---|---|
| 记忆 | `CODEBUDDY.md`（仓库根） | 每次会话自动注入，含 §1 开工自检与硬约束 |
| 会话注入 | `.codebuddy/settings.json` → `SessionStart` | 新会话 / resume / clear 时把清单注入上下文 |
| 长会话提醒 | 同上 → `UserPromptSubmit` | 同一会话每 30 分钟最多一次（`prompt-reminder.sh`） |
| 行为阻断 | 同上 → `PreToolUse(Bash)` | 拦：main 上 commit、推 main、强推、`--no-verify`、缺「验证」的 PR（`guard_git.py`） |

- **只校验可观测行为**（分支名、命令形态、PR body），不试图判断「是否读过文档」——与 §7「以产出为准」一致。
- 临时关闭：`CODEBUDDY_SKIP_GUARD=1 <命令>`，仅限知情的一次性操作，并在 PR 里写明原因。
- 自测（改门禁后必须跑）：`bash .codebuddy/hooks/selftest.sh`（16 例，正反两面都有）。
- 已知边界：只拦 `Bash` 工具中出现的 git 命令；IDE 内置 git 面板、`docker exec` 内的 git 不在范围内。
- 文件归属：`CODEBUDDY.md`、`.codebuddy/settings.json`、`.codebuddy/hooks/**` 由**流程/文档 owner** 维护，改门禁须附 `selftest.sh` 输出。

## 附录 · 本批复盘（2026-10-15）

| 现象 | 根因 | 对应条款 |
|---|---|---|
| t7 派给 CI 工程后停在 `open` 数小时无人领取 | 派单后未核对领取；owner 未回口令 | §2、§6 |
| 只能靠 mtime/进程猜「是否在忙」 | 无心跳/状态约定 | §2、§7 |
| 两条同名频道、看板任务 id 重叠、owner 不一致 | 重复开频道 | §1 |
| `.cnb.yml` 一度两个写者 | 中途改 owner 未显式释放 | §3 |
| PR #19 合并遗漏租户门，事后补 #21 | 合并后未回验 | §2（回验） |
| PR #18 跨端大打包 | 无 PR 粒度约束 | §5 |
