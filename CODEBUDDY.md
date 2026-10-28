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
```

## 5. 机械门禁（.codebuddy/hooks）

- `SessionStart`：注入本清单（新会话 / resume / clear）。
- `UserPromptSubmit`：每 30 分钟最多一次规范提醒（防长会话漂移）。
- `PreToolUse(Bash)`：阻断 **直推 main**、**强推**、**`--no-verify`**、**缺「验证」小节的 PR 创建**。
- 自测：`bash .codebuddy/hooks/selftest.sh`。
- 临时关闭：`CODEBUDDY_SKIP_GUARD=1`（仅限知情的一次性操作，PR 里写明原因）。
