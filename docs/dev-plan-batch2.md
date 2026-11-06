# 客户四点需求 — 第 2 批开发计划

> 版本：2026-11-06 · 依据：客户同日对四个问题的答复（见 §1 决策表）
> 状态：**已完成**，PR1–PR5 全部合并并随 `v0.0.7` 发布；后续计划见 `docs/dev-plan-remaining-2026-11.md`
> 关联契约：`docs/interfaces.md` §2 / §7 / §18.2 / §22.7 / §25.5 / §36 / §37 / §38 / §39

## 1. 范围与已确认决策

| # | 客户需求 | 客户决策 | 落地口径 |
|---|---|---|---|
| 1 | 数据源可打标签（开发 / 生产 / 测试） | 自由文本，统一管理；多标签筛选用 **AND** | 新增 `datasources.tags TEXT[]` + 租户级标签登记表；改名 / 删除对全租户生效；筛选 `@>` |
| 2 | 脱敏设置重复录入 | **可命名策略集 + 数据源绑定**，**立即影响存量数据源** | 策略集是引用而非复制；绑定后改规则下一次调用即生效；本地 `column_masks` 覆盖策略 |
| 3 | 令牌不能改数据源、不能再复制 | **需要轮换**，并**补 `expires_at`** | 新增 PATCH（改名称 / 角色 / 范围 / 过期）+ rotate（换 hash，旧令牌立即失效）；明文仍只在创建 / 轮换响应出现一次 |
| 4 | 0.0.6 无法用环境变量设全局时区 | **统一按一个时区**，不要多时区口径 | 新增 `platform.timezone`（IANA）+ `PLATFORM_TIMEZONE`；日界、保留期、归档文件名、前端展示全部跟随它 |

**非目标**：按用户 / 按租户覆盖时区；按表或按角色的脱敏粒度；正则 / 哈希脱敏；标签层级或颜色；令牌宽限期双活。

## 2. 关键设计结论

### 2.1 标签
- `datasources.tags` 是唯一事实来源；`tenant_tags` 只做登记与计数，用于「统一管理」页。
- 规范化：`trim` → 小写；长度 1..=32；禁止逗号与换行；单源最多 20 个；同源规范化后重复 ⇒ 400。
- 写数据源时自动登记未知标签（同一事务），避免「先建标签再选」的额外步骤。
- 改名 / 删除必须**原子**更新该租户所有数据源；被引用时删除默认 409，`?force=true` 才级联解绑。

### 2.2 脱敏策略集
- 生效集合 = 绑定策略规则 ∪ 该数据源本地掩码；**同名本地优先**（保持 §25 现有语义不变）。
- 绑定是外键引用：改策略即改所有绑定源，满足「立即影响存量」；解绑即回到纯本地。
- 执行点不变（`McpRouter::dispatch`），每次调用仍是一次查询（绑定 + 规则 + 覆盖合并取回），不加缓存。
- 策略被绑定时禁止删除（409）。

### 2.3 令牌
- PATCH 只改元数据，不触碰 `key_hash`，在用的令牌不受影响。
- rotate 原子替换 `key_hash`，**旧令牌下一请求即 401**，不设宽限期；已吊销 404、已过期 400（先 PATCH 延期）。
- `expires_at` 可空，NULL = 永不过期；过期与吊销同口径 401，不区分原因。

### 2.4 时区
- 唯一来源 `platform.timezone`；非法 IANA 名称启动即失败，不静默回退 UTC。
- 存储仍是 UTC 瞬时（`TIMESTAMPTZ`）；只改「自然日边界」与「渲染」。
- 跟随项：配额日键与 `reset_at`、用量日桶与 `today_calls`、审计默认日界、保留 cutoff、归档 / 备份文件名、前端 8 处时间列。
- 历史 `tool_usage_daily` 行不回溯改写；切换点写入升级说明。
- 缺省 UTC：文件名保持 `Z`；非零偏移用 `±HHMM`，避免「同一部署两种时间口径」。

## 3. PR 拆分与文件范围

### PR 1 — 契约冻结（本 PR，docs-only）
- 文件：`docs/dev-plan-batch2.md`、`docs/interfaces.md`
- 内容：新增 §36（标签）/ §37（脱敏策略集）/ §38（令牌）/ §39（时区）；修订 §2（`tags` 查询）、§7（`PLATFORM_TIMEZONE`）、§18.2（PATCH / rotate / `expires_at`）、§22.7（快照含 `tags`）、§25.5（策略集移出非目标）
- 验收：docs-ci 绿；引用小节存在；不新增未定义字段

### PR 2 — 数据源标签（Rust + 迁移 017 + 前端）
- 文件：`platform-storage/{datasource.rs,models?}`、`platform-admin/{dto.rs,handlers/datasource.rs,handlers/tags.rs,router.rs}`、`frontend/src/views/datasource/*`、`frontend/src/views/settings/*`、`frontend/src/locales/*`、`frontend/src/api/*`
- 迁移：`017_datasource_tags.sql`
- 反向：筛选从 `@>` 改成 `&&` ⇒ 多标签 AND 用例变红；改名不级联 ⇒ 重开数据源仍是旧标签（红）

### PR 3 — 令牌编辑 / 轮换 / 过期（Rust + 迁移 + 前端）
- 文件：`platform-storage/src/api_key.rs`、`platform-admin/{dto.rs,handlers/api_keys.rs,router.rs}`、`platform-cli`、`frontend/src/views/api-keys/*`
- 迁移：按落地顺序取号（预期 018）
- 反向：去掉过期判定 ⇒ 过期 key 仍可调用（红）；rotate 不换 hash ⇒ 旧 key 仍可用（红）

### PR 4 — 全局时区（Rust + 前端）
- 文件：`platform-core/src/config.rs`（新 `platform.timezone` + `chrono-tz`）、`platform-server/src/main.rs`（env 覆盖与启动校验）、`platform-storage/{quota.rs,retention.rs,archive.rs}`、`platform-gateway/src/middleware/governance.rs`、`platform-admin/{handlers/auth.rs,handlers/usage.rs,handlers/dashboard.rs}`、`frontend/src/utils/*`、8 个列表页
- 无迁移
- 反向：`Asia/Shanghai` 下配额 `reset_at` 必须是 `16:00Z`；去掉换算 ⇒ 变红

### PR 5 — 脱敏策略集与绑定（Rust + 迁移 + 前端）
- 文件：`platform-storage/src/mask_policy.rs`、`platform-admin/{dto.rs,handlers/mask_policies.rs,handlers/datasource.rs,router.rs}`、`platform-gateway/src/{router.rs,mask.rs}`、`frontend/src/views/settings/*`、`frontend/src/views/datasource/components/*`
- 迁移：按落地顺序取号（预期 019）
- 反向：解绑后策略掩码不生效（红）；同名本地覆盖优先（红）；去掉租户条件 ⇒ 跨租户 404 用例变红

## 4. 顺序与并行度

`[并行度] 串行`（逐项论证）：

1. 四个 PR 都改 `platform-admin/src/dto.rs`、`frontend/src/locales/*.ts`，且迁移编号必须按落地顺序取号（§19.1「先落地者取号」）——文件集合相交；
2. 每项都要真 PG16 + `pnpm verify`，验证只能由一个集成 owner 串行跑，避免 `target/` 与 pnpm store 互相污染；
3. 单 PR 规模均 ≲800 行，符合 §14.4 否决项「协调成本高于并行收益」。

依赖：PR1 → PR2 → PR3 → PR4 → PR5。PR4 与 PR5 都可独立回滚，不依赖对方。

## 5. 验证矩阵（每个 PR 最低要求）

| 变更 | 最低验证 |
|---|---|
| Rust lib / handler | `cargo fmt --all --check` + `clippy --workspace --all-targets -D warnings` + `check --workspace --all-targets` + 相关单测（Docker `rust:1.94`） |
| 迁移 / 存储 / 脱敏 | 上述 + 真 PG16（`TEST_DATABASE_URL`）跑对应 `--test`，确认未静默 skip |
| 前端 | `corepack pnpm --dir frontend verify` + 受影响 e2e（标签筛选、密钥轮换、脱敏绑定） |
| 文档 / 契约 | docs-ci + 引用路径存在 + 消费者小节存在 |

## 6. 风险

1. **标签删除**是破坏性操作：默认 409，只有显式 `force` 才级联；UI 必须显示引用数。
2. **策略集**放大 §25.1 的「同名列一起掩码」：策略页需明确提示按列名匹配，且提供试算。
3. **令牌轮换**会打断在线 Agent：UI 二次确认并提示「旧令牌立即失效」；审计记录操作者。
4. **时区切换**改变日界：配额可能在切换当天出现一次短日 / 长日；历史日桶不回溯，升级说明必须写清。
5. **时区依赖**（`chrono-tz`）进入 `Cargo.toml`（共享文件），只在 PR4 改，避免其它 PR 冲突。

## 7. 升级与兼容

- 全部为加法：新列 / 新表 / 新端点；缺省值保持旧行为（空标签、未绑定策略、NULL 过期、UTC 时区）。
- 唯一的语义变化：设置非 UTC 时区后，自然日边界随之改变；这是客户明确要求的「统一口径」。
- 回滚：关闭时区配置即回到 UTC；解绑策略即回到 §25；轮换不可逆（旧令牌失效），需提前通知。

## 8. 状态

- 2026-11-06：PR1–PR5 全部合并（#244–#248），随 `v0.0.7` 发布；契约 §36–§39 生效。
