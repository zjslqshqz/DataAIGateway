# 0.0.9 与第 2/3 批 — 剩余开发计划

> 版本：2026-11-06 · 基线：`main` `3c7ab1d`（`v0.0.8` tag）
> 用途：**会话切换恢复入口**。新会话先读 §1–§3 恢复上下文，再按 §10 的顺序开工；每完成一项回写 §9。
> 关联：`docs/interfaces.md`、`docs/progress.md §7`、`docs/dev-plan-batch-inspection.md`、`docs/dev-plan-batch2.md`、`docs/release-runbook.md`
> 2026-11-09：`interfaces.md §40` 已被「数据源创建 id 冲突」占用（#286）；B2 的契约号顺延为 **§41 / §42**。

## 1. 已交付基线

| 批次 | 内容 | PR | 发布 |
|---|---|---|---|
| 批量巡检第 1 批 | `gateway_status`、`execute_query` 预算/截断元数据、`missing_schema`（默认）、`search_schema_page` + 去重、429 两面 | #235–#240 | v0.0.7 |
| 客户四点需求 | 数据源标签、脱敏策略集与绑定、API Key 编辑/轮换/过期、全局时区 | #244–#248 | v0.0.7 |
| Docker 启动预检 | 入口等待 DB + schema 状态、readiness healthcheck、启动摘要 | #249 | v0.0.7 |
| 0.0.7 回归修复 | F-01 显式非法 schema、F-02 `build_version`、F-03 游标文案、Skill 1.1.1 | #250–#252 | v0.0.8 |

- `v0.0.7` = `4a572c0`；`v0.0.8` = `3c7ab1d`（tag 已推，发布流水线在跑）。
- 契约已冻结到 `§39`：`§36` 标签、`§37` 脱敏策略、`§38` 令牌、`§39` 时区；迁移到 `019`。
- 工作区干净；根目录仍有 3 个未跟踪评审稿（见 §8）。

## 2. 验证基线（本地实测，2026-11-06）

```
cargo fmt --all --check / clippy --workspace --all-targets -D warnings / check --all-targets   全绿
cargo test --workspace --lib                         326 passed / 0 failed
真 PG16 platform-storage --test repos                 30 passed / 0 failed
corepack pnpm --dir frontend verify                  全绿
```

CI：第 1 批、四项需求、Docker 预检、0.0.8 修复的每个 PR 均 backend / frontend / e2e / docs 全绿。

## 3. 未完成总表

| ID | 事项 | 优先级 | 目标版本 | 依赖 | 状态 |
|---|---|---|---|---|---|
| REL-01 | 0.0.8 发布后验证（流水线、`build_version`、TC-11 复测） | P0 | v0.0.8 | tag 已推 | **已完成（2026-11-06 客户复测 6/6）** |
| T-01 | 429 / `Retry-After` 端到端用例（F-05） | P1 | v0.0.9 | 无 | **已完成（#255）** |
| T-02 | 新功能 e2e（标签/轮换/策略绑定/时间展示） | P1 | v0.0.9 | 无 | **已完成（#262）** |
| T-03 | PG / MySQL 显式非法 schema 容器用例 | P1 | v0.0.9 | Docker | **已完成（#258）** |
| T-04 | API Key PATCH / rotate / 过期 HTTP 用例 | P1 | v0.0.9 | 真 PG16 | **已完成（#256）** |
| B2-01 | `inspect_metadata` 工具 | P2 | v0.1.0 | 契约 §41 | **已完成（#290，2026-11-09）** |
| B2-02 | 批量 `sample_data` | P2 | v0.1.0 | 契约 §42、B2-01 的部分元数据能力 | **已完成（#292，2026-11-09）** |
| B3-01 | `table_stats`（MySQL v1） | P3 | v0.1.x | B2-01 | **已完成（#294，2026-11-09）** |
| B3-02 | 无状态 schema 快照 / hash | P3 | v0.1.x | B2-01 | **已完成（#296，2026-11-09）** |
| B3-03 | 结构化错误码 | P3 | 大版本 | 全量契约评审 | **S1–S4 已完成（#300/#302/#304/#305），S5 文档待开** |
| X-01 | 健康检查模板注册（独立立项） | P4 | 待定 | 产品确认 | 未开工 |
| X-02 | 真集群运行时冒烟 | P4 | 暂缓 | 集群环境 | 暂缓（#64） |
| DOC-02 | 评审稿归档 | P4 | — | — | 已关闭（2026-11-06：不归档） |

## 4. REL-01：0.0.8 发布后验证

> 2026-11-06：`v0.0.8` 发布成功，客户复测 **6/6 通过**：`build_version=0.0.8`，TC-11 三条路径均返回 `missing_schema`。REL-01 关闭。
>
> 客户报告 TC-09 仍显示旧文案 `cursor does not match the sql`；实测 `v0.0.8` 内已是 `cursor does not match the query`（`git show v0.0.8:backend/crates/platform-mcp-server/src/tools.rs` 第 1236 行），且 0.0.8 自带 Skill 1.1.1（客户对照的是 1.1.0）。判断为客户报告沿用了 0.0.7 的记录，待其重跑 TC-09 并更新 Skill。

1. tag 流水线：`release-amd64` / `release-arm64` / `release-manifest` 全绿；`latest` 指向新 digest；SBOM 两份非空。
2. 线上 `gateway_status.build_version` 必须是 `0.0.8`（命令见 `docs/release-runbook.md §4`）。
3. 客户回归 TC-11 复测：
   - `list_tables {"schema":"nope"}` → `BadRequest: missing_schema: nope`；
   - `describe_table {"schema":"nope","table":"authorizers"}` → 同上；
   - `sample_data {"schema":"nope","table":"users"}` → 同上；
   - schema 存在但为空 → 仍返回 `[]`。
4. F-03 复测：用 `search_schema_page` 的游标换 keyword，报错应为 `cursor does not match the query…`。

## 5. P1 测试债（目标 v0.0.9）

### T-01 429 / Retry-After 端到端（已完成，#255）

- **现状**：实现已有（`platform-gateway/src/error.rs`、middleware），但 `platform-gateway/tests` 与 `platform-admin/tests` 都没有 429 用例；客户报告 F-05 未验证。
- **做法**：两层验证。① 单测 `GatewayError::RateLimited` 序列化出 `retry_after_secs`；② 集成：把某工具 `daily_quota` 设为 1，连调两次，断言 REST 返回 429 + `Retry-After`，MCP 返回 JSON-RPC error 且 `data.retry_after_secs` 与 REST 一致。
- **文件**：`backend/crates/platform-gateway/tests/`（新增 `rate_limit.rs` 或扩展 `rmcp_http.rs`）、`backend/crates/platform-admin/tests/`（REST 面）。
- **验收**：两条路径各 1 条用例；**反向**：去掉 `Retry-After` 头 / `data` 字段 → 对应用例变红。
- **风险**：配额按 UTC 日起算（时区改动后按配置时区），测试要固定时区为 UTC，避免跨日抖动。

### T-02 新功能 e2e（已完成，#262）

- **现状**：`frontend/e2e` 共 23 个 spec，没有覆盖本次四项需求：无 `ds-tag-filter`、`api-key-rotate`、`mask-policy-select`、时间展示断言。
- **做法**：
  - `02-datasource.spec.ts`：新建带标签的数据源 → 列表出现标签 → 多选筛选 AND → 设置页改名后列表同步；
  - `15-api-keys.spec.ts`：编辑名称/范围 → 轮换 → 旧明文调用失败、新明文可用；
  - `19-column-masks.spec.ts`：设置页建策略 → 数据源绑定 → 继承规则可见 → 本地覆盖打标；
  - 新增或扩展一条：列表时间列不含 `T..Z` 原始串（配置时区为 UTC 时也应格式化）。
- **文件**：上述 spec；必要时补 `data-testid`。
- **验收**：`pnpm --dir frontend e2e` 与 CI `e2e-ci` 全绿；**反向**：去掉标签筛选绑定 → 用例变红。

### T-03 PG / MySQL 显式非法 schema 容器用例（已完成，#258）

- **现状**：F-01 只有 SQLite 单测；三方言逻辑同一份，但 PG/MySQL 的 `schema_exists` 未在容器里验证。
- **做法**：在 `backend/crates/platform-datasource/tests/describe_table_containers.rs` 增加：显式 `schema = "nope"` 的 `list_tables` / `describe_table` / `sample_data` → `missing_schema`。
- **验收**：`cargo test -p platform-datasource --test describe_table_containers -- --ignored` 在 Docker 下通过；CI `container-tests` 覆盖。

### T-04 API Key PATCH / rotate / 过期 HTTP 用例（已完成，#256）

- **现状**：存储层真 PG 用例已覆盖核心语义；`progress #88` 明确 HTTP 层未加独立用例。
- **做法**：扩展 `backend/crates/platform-admin/tests/api_keys_http.rs`：
  - PATCH 改名/角色/范围 → 200 且列表反映；跨租户 404；
  - rotate → 旧 raw key 调 MCP 401、新 key 成功；
  - `expires_at` 过去时间 → 创建/修改 400；过期 key 调用 401。
- **验收**：真 PG16；**反向**：PATCH 改 `key_hash` → 旧 key 仍可用，用例必须变红。

## 6. P2 第 2 批（目标 v0.1.0，需产品确认）

### 6.1 契约缺口（先冻结，再动码）

- 新增 `§41 inspect_metadata`：工具名 `<ds>_inspect_metadata`，固定 SQL、参数化 `schema` / `tables`，覆盖 `TABLES` / `COLUMNS` / `STATISTICS` / `KEY_COLUMN_USAGE` / `REFERENTIAL_CONSTRAINTS`，并带 engine / charset / data_length / index_length；游标分页；必须走 `allowed_schemas` 与租户校验，纳入审计。
- 新增 `§42 批量 sample_data`：多表采样、逐表结果与逐表错误、总字节预算、单表 `limit`、脱敏在出口统一应用。
- 同步修订 `§8.2` 工具计数、`§18.1` `tools/list` 语义、`§10` 策略默认值；`BASE_TOOLS` 与前端工具页计数同步。

### 6.2 待冻结的设计问题

1. `inspect_metadata` 的出参形状：按表聚合还是行列式（每列一条）？游标按 `(schema, table, ordinal)` 还是 offset？
2. `tables` 过滤上限与非法表名处理（不存在 → 空还是逐表错误）。
3. 批量 `sample_data` 的命名（`sample_tables` / `batch_sample_data`）与单次表数上限。
4. 部分失败语义：整单失败还是 `samples[].error` 逐表返回（评审倾向后者）。
5. 与现有 `search_schema_page` 游标是否共用一套编码（建议共用）。

### 6.3 PR 拆分与文件范围

| PR | 内容 | 文件 |
|---|---|---|
| B2-PR1 | 契约冻结 §41/§42 + 修订 §8.2/§10/§18.1 | `docs/interfaces.md` |
| B2-PR2 | `inspect_metadata` 三方言实现 + 工具 + 策略/输出 schema + 测试 | `platform-datasource/src/adapter.rs`、`platform-mcp-server/src/tools.rs` |
| B2-PR3 | 批量 `sample_data` + 逐表错误 + 脱敏验证 | 同上 + `platform-gateway/src/masking.rs`（验证） |

顺序：B2-PR1 → B2-PR2 → B2-PR3；PR2/PR3 都改 `adapter.rs` / `tools.rs`，**串行**。

### 6.4 验证矩阵

- 三方言：SQLite 单测 + PG/MySQL 容器用例（`--ignored`）；
- 工具计数 / `tools/list`：更新既有计数测试与前端工具页；
- 安全：`allowed_schemas` 越界 → `SqlRejected`；跨租户 → 404；
- **反向**：去掉表过滤 → 越界表出现在结果；去掉逐表错误 → 部分失败变整单失败。

## 7. P3 第 3 批（方向，未排期）

- **B3-01 `table_stats`**：先 MySQL v1（`data_length` / `index_length` / `auto_increment` / `engine` / `CHECKSUM TABLE`）；PG / SQLite 另议；`ddl_fingerprint` 需归一化（AUTO_INCREMENT、时间戳），否则每次快照都变。
- **B3-02 无状态快照**：返回归一化 JSON + hash，客户端自行比对；**不建表、不持久化**。
- **B3-03 结构化错误码**：影响所有错误形状，属破坏性变更，必须大版本 + 全量契约评审，不与前两项同批。

## 8. 独立立项与仓库卫生

- **X-01 健康检查模板注册**：注册 + 审核 + 存储 + 脱敏 + 审计，独立子系统；v1 仍建议客户用 `execute_query` 的 SQL 模板。
- **X-02 真集群冒烟**：按 `deploy/k8s/SMOKE-TEST.md`，环境不具备，维持暂缓（`progress §7 #64`）。
- **DOC-02 评审稿（已关闭，2026-11-06）**：客户决定不归档——评审结论已收敛进本计划书 §5–§7，根目录的评审稿保持未跟踪、不入库；后续以本文件为唯一开发依据。

## 9. 状态回写规则

每完成一项：
1. 更新 §3 状态（`未开工` → `进行中` → `已完成 + PR 号 + 日期`）；
2. 在 `docs/progress.md §7` 追加一条（含真实验证输出与反向用例）；
3. 若契约变化，先合并契约 PR，再改本文件的目标版本。

## 10. 顺序与并行度

```
REL-01（发布验证）
  → T-01 429 → T-04 API Key HTTP → T-03 容器用例 → T-02 e2e
  → B2-PR1 契约 → B2-PR2 inspect_metadata → B2-PR3 批量 sample_data
  → B3-01/B3-02 → B3-03（大版本）
```

`[并行度] 串行`。理由：

1. T-01/T-04 都改测试与错误模型，T-03/T-02 分别是容器与 e2e 重型验证，同一集成 owner 串行跑；
2. B2 的两个代码 PR 都改 `adapter.rs` / `tools.rs`，文件相交；
3. 每项规模均 ≲600 行，命中 §14.4 否决项（协调成本高于并行收益）。

若必须并行：只允许「T-02 e2e」与「T-03 容器用例」分波，且重型任务同时最多 1 个（§9）。

## 11. 每 PR 最低验证

| 变更 | 最低验证 |
|---|---|
| Rust lib / handler | `cargo fmt --all --check` + `clippy --workspace --all-targets -D warnings` + `check --workspace --all-targets` + 相关单测 |
| 存储 / 管理面 | 上述 + 真 PG16（`TEST_DATABASE_URL`）对应 `--test`，确认未静默 skip |
| 三方言 / 容器 | 上述 + Docker `--ignored` 用例（PG/MySQL/SQLite） |
| 前端 | `corepack pnpm --dir frontend verify` + 受影响 e2e |
| 契约 / 文档 | docs-ci + 引用小节存在 + 消费者测试通过 |

## 12. 风险登记

| 风险 | 影响 | 处置 |
|---|---|---|
| 429 用例依赖配额与日界 | 跨日/时区抖动导致假红 | 固定 UTC、单测 + 集成双层 |
| e2e 依赖完整栈与时间格式 | 本地不可跑、CI 慢 | 复用现有 stack helper；断言「不是原始 ISO」而非固定字符串 |
| `inspect_metadata` 形状未定 | 返工 | 先冻结 §41，再动码；PR2 不夹带批量采样 |
| 工具计数变化 | 旧测试/前端/Skill 计数失效 | 同一 PR 更新 `BASE_TOOLS`、计数测试、工具页与 Skill |
| 结构化错误码 | 破坏所有客户端 | 大版本，单独立项，不与第 2/3 批混发 |
| 版本号再次漂移 | 客户端能力误判 | `BUILD_VERSION` + runbook 核对（已落地），发布检查清单保留 |

## 13. 快速恢复清单（新会话）

1. `git log --oneline -5`，确认 `main` 至少包含 `3c7ab1d`；
2. 读本文件 §3，挑一个 `未开工` 且依赖已满足的 ID；
3. 读对应契约小节与现有实现（文件路径见各节）；
4. 按 §11 验证并回写 §9。
