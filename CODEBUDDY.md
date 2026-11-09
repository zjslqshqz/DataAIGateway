# DataAIGateway — Agent 开工必读

> 本文件随会话自动注入。**任何任务（含子 agent、worktree 内会话）动代码前先完成 §1**。
> 规范全文：`docs/team-collaboration.md` · 契约以 `docs/interfaces.md` 为准 · 当前进度与遗留：`docs/progress.md`

## 1. 开工自检（阻塞，按序）

1. 读 `docs/team-collaboration.md` **§2 / §3 / §9 / §10**（任务时限、单一 owner、资源预算、验证矩阵）。
2. 读 `docs/interfaces.md` **§14.1**，以及**本次任务对应的契约小节**（改契约先冻结、再动码）。
3. 读 `docs/progress.md` **§7「已知限制与未完成」**；任务里「XX 已就绪」一律先 `grep` / `ls` 核实（§14.1 #10），不成立即报阻塞。
4. 一句话回报：**已读 + 本次适用的 3 条硬约束 + 文件范围**。

未完成 1–4 不得 `Write` / `Edit`。发现规则与仓库现状冲突，先回报，不要按旧文档动工（§14.1 #9）。

## 2. 硬约束

- **一律分支 + PR**，禁止直推 `main`、禁止强推；**一 PR 一主题**（§5 / §17）。
- **单一 owner**：一文件同一时刻只有一个写者；`docs/**` 仅文档 owner 可改（§3 / §14.1 #3）。
- **契约先行**：改 `interfaces.md` 冻结段落（§2.1 / §4.1 / §6 / §10.2 / §11.1 / §17 / §18）必须先改契约并写兼容性说明（§7.3）。
- **反向用例**：阻断 / 过滤 / 校验类改动，必须有一条「去掉改动就变红」的测试（§7.1）。
- **真实依赖**：租户 / SQL / 凭证类用例进 `db-tests`（真 PG16），不用 mock 顶替（§7.2）。
- **交付 = 落盘 + 证据**：改动在 `/workspace` 且 `git status --short` 可见，并贴真实命令输出；口头「完成」不算（§8 / §14.1 #11）。
- **本地 CI 先行 + 自动合并（2026-11-09 起云 CI 停用期）**：先按 `docs/ci-local-verification.md` 跑本地矩阵，**全绿后才开 PR**；PR 创建并确认 `mergeable` 后由提交方**自动合并**，不再等待额外确认；合并后把结果记入 `docs/progress.md` 或 PR body。
- **等待固定 30s**，且必须有上限次数与超时退出，禁止逐次累加（§14.1 #16）。
- **文档双向准确**：宣称「已实现」须有代码路径佐证，代码落地须同批回改「已知限制」（§14.1 #9）。

## 3. 改动类型 → 最低验证（§10.2）

| 变更 | 最低验证 |
|---|---|
| Rust lib / handler | `cargo fmt --all --check` + `clippy --workspace --all-targets -D warnings` + `check --workspace --all-targets` + 相关单测 |
| DB / storage / admin | 上述 + 真 PG16（`TEST_DATABASE_URL`）跑对应 `--test`，确认未静默 skip |
| 前端 | `corepack pnpm --dir frontend verify`（format/lint/stylelint/type-check/build）+ 受影响 e2e |
| CI / deploy | YAML 解析 + `docker compose config` + 相关静态校验（kubeconform / helm template） |
| 文档 / 契约 | 引用路径存在、契约小节存在、读者（消费者）测试通过 |

> 沙箱无宿主 Rust/Node 时，用 Docker 镜像内编译验证；**不要用未按当前源码重编的 `target/` 下结论**（§14.1 #5）。
>
> **2026-11-09 起云 CI 停用**（CNB 配额耗尽）：PR 不跑云 CI，按 `docs/ci-local-verification.md` 在本地执行对应矩阵，并在 PR body 贴真实命令输出；未执行项列「未验证」。恢复条件见该文档 §4。

## 4. 常用命令

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check --workspace --all-targets
cargo test --workspace
cargo test -p platform-storage --test repos        # 需 TEST_DATABASE_URL（真 PG16）
cargo test -p platform-datasource -- --ignored     # 需 Docker（testcontainers）
corepack pnpm --dir frontend verify
docker compose config && docker compose -f docker-compose.dev.yml config
# 云 CI 停用期：按 docs/ci-local-verification.md 在本地执行上述矩阵并记录输出
./deploy/ci/local-all.sh --dry-run   # 查看全量本地矩阵；去掉 --dry-run 执行
```

## 5. 机械门禁（.codebuddy/hooks）

- `SessionStart`：注入本清单（新会话 / resume / clear）。
- `UserPromptSubmit`：每 30 分钟最多一次规范提醒（防长会话漂移）。
- `PreToolUse(Bash)`：阻断 **直推 main**、**强推**、**`--no-verify`**、**缺「验证」小节的 PR 创建**。
- 自测：`bash .codebuddy/hooks/selftest.sh`。
- 临时关闭：`CODEBUDDY_SKIP_GUARD=1`（仅限知情的一次性操作，PR 里写明原因）。

## 6. 并行开发默认规则（多 agent，2026-10-28）

> 派单方（lead / 集成 owner）与接单方（开发 agent）都按本节执行；本节是 §1–§5 在并行场景下的细化，冲突时以本节为准。

**第 0 步（阻塞）：先判并行度，再算预算，再派人。** 接到任务先花 5 分钟评估，结论只有三档：`串行` / `分波并行(波次)` / `全并行(N)`。**五项硬条件任一不满足即不得并行**：

- ① 各 agent 的**写文件集合两两不相交**（且不含共享文件：`Cargo.toml`、`Cargo.lock`、`dto.rs`、`locales/*.ts`、`config/**`、`docs/**`、`.cnb.yml`）；
- ② 依赖的**契约 / 类型 / trait 签名已冻结且有出处**（`interfaces.md` 小节或已合并代码）；
- ③ 任务里「已就绪 / 已完成」的前置产物经 `grep` / `ls` **核实为真**（§14.1 #10）；
- ④ **无人依赖他人中间产物**（有先后依赖 ⇒ 只能分波：波内并行、波间串行）；
- ⑤ **加进来后仍在 80% 资源线内**：按 `team-collaboration.md §9` 权重核算，**并行后累计 ≤ 80%（≈12.8 vCPU / 25.6 GiB）**。放不下就**排队**，先放轻量任务填谷——**不得为了并行而超开**。

**并行数 N 取「文件不相交的 agent 数」与「预算放得下的并发数」的较小值**；资源线是**硬上限**，不是目标值。重型任务（全量编译 / 镜像 / 真 PG / e2e）**同时最多 1 个**，与其它重型串行。运行中每 5–10 分钟复核，逼近 80% 即降级（暂停新任务、缩小验证范围、清理临时容器）。

**否决项**（命中即串行，来自本仓实测）：改动 ≲300 行 / 写文件 ≤5 个 / 只有一个 keystone 改动（一处 trait 变更牵动全部下游）/ 只有一个 owner 能跑验证。满足任一 ⇒ 协调成本高于并行收益，1 人做完。

结论写在派单**第一行** `[并行度]`，并在 PR「变更」里保留一行；判定细则与「重判点」见 `team-collaboration.md §14.4`。

1. **再按预算派人**（并行度已由 ⑤ 夹紧）：按 `team-collaboration.md §9` 的权重核算 `uptime` / `free -h` / `docker stats`，累计不超过 80%（约 12.8C / 25.6 GiB）。
2. **开发 agent 只写源码**：不跑 `cargo` / `docker` / `pnpm` / 镜像构建；自检限 `git diff --check`、读代码、语法与静态检查。集成 owner 在合并前一次性跑 §3 矩阵，避免多份构建互相污染 `target/`。
3. **一文件一 owner**：派单必须写明文件范围（到目录或文件），越界即回退。共享文件（`Cargo.toml`、`Cargo.lock`、`dto.rs`、`locales/*.ts`、`.cnb.yml`、`docs/**`）串行改，或合并时由集成 owner 做 3-way merge，不得互相覆盖。
4. **各自工作区**：每个 agent 一个 `git worktree` + 独立分支，**禁改 `/workspace` 主检出**；交付 = 推分支（PR 由 lead 开，一 PR 一主题），不代合并。
5. **状态节奏**：开工先回报「已读 + 3 条硬约束 + 文件范围」；每完成子步骤或 **≤20 分钟**报一次；阻塞**立即**上报，禁止静默空转（§2 / §7）。
6. **等待固定 30s**：轮询与等待一律固定 30s，且有上限次数与超时退出（§14.1 #16）。
7. **验收口径不变**：阻断 / 过滤 / 校验类改动必须有「去掉改动就变红」的用例；租户 / SQL / 凭证类用例进 `db-tests`（真 PG16）；PR body 必带「验证」小节（门禁会拦）。
8. **契约先行**：改 `interfaces.md` 冻结小节先冻结再动码；发现契约缺口回报 docs owner，**不得自创字段 / 错误码**。
9. **收工清理**：删除临时 worktree（`git worktree remove`）与测试容器，`git worktree prune`；不在共享树留未提交改动。
