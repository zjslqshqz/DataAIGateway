# DataAIGateway 开发计划 v2（进度之后）

> 制定日期：2026-10-15 · 基线：`docs/progress.md`（HEAD `e1a2417`：dev-spec 35 任务 + optimization-plan 主体批次均已落地）
> 前序计划：`docs/optimization-plan.md`（v1.1 之后，P0–P2 主体已完成）
> 定位：本计划**只覆盖仍未完成项 + 本次核对新发现的问题**，不重复已完成工作。

---

## 0. 一句话现状

平台功能已闭环：注册数据源 → 自动暴露为 MCP 工具 → 凭证隔离 / 只读守卫 / 多租户 / 限流 / 审计 / 工具治理 / 资源提示词 / 外部联邦，前端 13 页，单镜像多架构 + CI 门禁（M4-C4 新增 e2e / 容器用例作业；**PR #17 首跑：e2e 通过，容器用例暴露端口白名单问题、已修复**）。

剩余工作收敛为四类：**文档一致性、凭证体系收尾、测试纵深、UI 收口**，外加一项**需拍板才能排期的协议兼容问题**。

---

## 1. 本次核对结论（进度文件 vs 代码）

> **复核订正（2026-10-15，t12）**：下表「待办」项 **A1 / A2 / B2 / B1 / E2** 均已落地，各行结论已改为 ✅；证据见「代码实际」列。本表原为 2026-10-15 早前的核对快照，遗留失真已修正。

| 项 | progress.md 声称 | 代码实际（证据） | 结论 |
|---|---|---|---|
| P0 凭证加密（账号密码 + 加密入库） | **未提及**（§3.1 只列 env/vault/k8s/inline） | 已实现：`platform-datasource/src/crypto.rs`、`CredentialRef::Encrypted`、迁移 `005_encrypted_credentials.sql`、前端默认 `password` 模式 | **文档漏记** → 待办 D1 |
| `PLATFORM_MASTER_KEY` | §8 环境变量表**未列** | `platform-server/src/main.rs:53` 启动即 `CredentialCipher::from_env()?`（必填、缺失拒绝启动） | **文档漏列** → 待办 D2 |
| `PLATFORM_MASTER_KEY_FILE` | `.env.example` 标注「拟议，尚未实现」 | **已实现**：`platform-datasource/src/crypto.rs:31`（env 名）、`:55`（`from_env` 优先级 `KEY`→`FILE`）、`:78`（`from_file`） | ✅ **已订正**（A1 完成） |
| 主密钥轮换 | 无 | **已实现**：`platform-cli credential reencrypt --from-version N`（`platform-cli/src/main.rs:201`、`credential.rs`） | ✅ **已订正**（A2 完成） |
| `daily_quota` 每日配额 | §7.8 记为未实现 | **已实现**：迁移 `008_daily_quota.sql` + `platform-storage/src/quota.rs` + `ToolGovernor` 判定 | ✅ **已订正**（B2 完成） |
| 用户管理（前端 + 后端） | §7.4 记「后端 API 已就绪、前端未创建」 | **两端均已实现**：后端 `platform-admin/src/handlers/users.rs` + `router.rs:79-87` + `platform-storage/src/user.rs:214,244`；前端 `views/users/` + `router/routes.ts:89` | ✅ **已订正**（B1 前后端 + t11 完成） |
| i18n 全覆盖 | §3.4 / §7.4 要求 | **已 $t 化**：`DataSourceForm/index.vue:81` 用 `$t('datasource.credentialVault')` 等 | ✅ **已订正**（E2 完成） |
| 组件层迁移 | 「已迁移 8 页」 | 基线 grep 命中 8 个 view；**M4-E 后复用共享组件的页面增至 13 个** | ✅ E1 已收口（M4-E，2026-10-15）：dashboards/settings/login/error/mcp-debug/mcp-tools/detail 均已在基线接入共享层 |
| dev-spec §0.5 客户端标注 | D4 连带修订 | 已标注「Claude / Cursor 不支持」 | ✅ 已完成 |

---

## 2. 待办清单（按优先级）

> **状态订正（2026-10-15，t12）**：以下待办**已落地**，无需再排期——**A1**（`crypto.rs` FILE 来源）、**A2**（CLI `credential reencrypt`）、**B1**（`/users` 前后端 + t11）、**B2**（`daily_quota`）、**E2**（i18n 硬编码已清零）。**D1–D3** 已随 `progress.md` 本次修订一并完成。
> **2026-10-29 状态：本文档待办已清零**——**F1**：2026-10-15 出简报 `docs/f1-protocol-options.md` 定为 A 方案（维持 `2026-07-28`），2026-10-29 完成两条零成本收尾（§7 #55）；**B4**（多租户 UI）：2026-10-15 交付（`/tenants` 页，PR #47 前后）。原文「仍未完成/待决策：F1、B4」作废。**B3** ✅ 存储层 + 配置 + **服务端装配均已落盘**（t18，2026-10-15：`main.rs:110` spawn `run_retention_loop`；`retention_days` 缺省 0 = 不清理，见 `interfaces.md §17.4`）；**C4** ✅ 已接入 CI 门禁（PR `container-tests` + `e2e-ci`，首跑待验证）；**E1/E3/E4** M4-E 收口（E1 ✅ 已满足 / E4 ✅ 完成 / E3 ✅ 已完成，2026-10-15 补收尾）。

### D — 文档一致性（P0，成本最低，建议立即做）
- **D1** 修正 `progress.md §3.1`：补「账号密码（默认）→ 服务端加密入库」路径，明确 env/vault/k8s 已降为「高级」可选，inline 仅测试。
- **D2** 修正 `progress.md §8` 环境变量表：新增 `PLATFORM_MASTER_KEY`（必填）行，并标注 `MASTER_KEY_FILE` 为待实现。
- **D3** 在 `progress.md §7 已知限制` 补「主密钥轮换未实现」「`MASTER_KEY_FILE` 未实现」两条。

**验收**：仅读 progress.md 即可完整还原凭证模型与启动前置条件，无需翻代码。

### F — 决策项（P0，阻塞排期）
- **F1 MCP 协议兼容**（progress §7.1 / `docs/f1-protocol-options.md`）：`2026-07-28` 是 MCP **当前稳定规范**，`rust-mcp-sdk` 2.0 只支持它；更早版本（`2025-11-25` / `2025-06-18` 等）会被 `400 -32022` 拒绝。**简报结论（2026-10-15）**：维持 **A** + 两条零成本收尾；**B2**（迁移官方 `rmcp`，自动协商）为**触发式后备**；C 不排期。原选项：
  - **A. 维持现状**：只服务自研 Agent / 可探测新协议的客户端 —— 零成本。（✅ 简报采纳）
  - **B1. 降到 `rust-mcp-sdk` 1.x（`2025-11-25`）** —— ⛔ 不推荐（把项目钉在上一代）。
  - **B2. 迁移官方 `rmcp`（自动协商，兼容旧版）** —— 🎯 出现真实外部客户端需求就做（含 MSRV/CI 连带 + 传输重验）。
  - **C. 自研兼容薄层** —— ❌ 不排期。
  - **待上级最终认可简报后收口。**

### A — 凭证体系收尾（P1）
- **A1** 实现 `PLATFORM_MASTER_KEY_FILE`（interfaces §9.1 优先级：`KEY`（非空）→ `FILE`）。
  Owner：`platform-datasource/src/crypto.rs` + `platform-server/src/main.rs`。
- **A2** 主密钥轮换 CLI：`platform-cli credential reencrypt --from-version N`，遍历重加密并递增 `key_version`（optimization-plan §1.2.5）。
  Owner：`platform-cli`（新增子命令）。

**验收**：配 FILE 来源可启动；轮换后旧/新版本密文均可正常解密；CLI 有测试覆盖。

### B — 功能补齐（P1 / P2）
- **B1**（P1）用户管理前端页 `/users`：列表 / 创建 / 改角色 / 删除，仅 admin；含「最后一个 admin 不可降级/删除」「不可自删」的前端提示。✅ **前后端均已实现**（2026-10-15）：后端 `platform-admin/src/handlers/users.rs` + `router.rs:79-87`、`platform-storage/src/user.rs` 改角色/删除（事务化）；前端页面已上线。契约见 `interfaces.md §5.3`。
  Owner：`frontend/src/views/users/*` + 路由 + i18n（后端 t11 归「凭证后端」新增范围）。
- **B2**（P1）`daily_quota` 每日配额：按 `(tenant, datasource, tool)` 的按日计数器 + 跨天重置，超限返回规范错误码（optimization-plan §2.1）。
  Owner：`platform-core`（策略模型）→ `platform-storage`（迁移/仓储）→ `platform-gateway`（判定），**串行**。
- **B3**（P2）审计日志保留/归档策略：可配置保留天数 + 定时清理 / 导出归档（progress §7.6）。✅ **已落地（2026-10-15，含 t18 装配）**：`platform-storage/src/{retention,archive}.rs` + `platform-core::AuditConfig` + `config/default.yaml` 的 `audit.*` 已实现；`platform-server/src/main.rs:110` 启动时 `tokio::spawn(run_retention_loop(...))`，循环自门控（缺省 `retention_days = 0` ⇒ 不清理）。契约见 `interfaces.md §17`。本批已 `cargo fmt --check` / `clippy -D warnings` / `cargo test --workspace` 验证通过。
- **B4**（P2）多租户管理 UI：租户 CRUD（现由启动引导 + CLI 创建），优先级最低。✅ **已完成（2026-10-15）**：后端 `/api/v1/tenants*`（`interfaces.md §5.4`，仅 `default` 租户 admin）+ 前端 `/tenants` 页。

### C — 测试纵深（P1）
- **C1** SQL 预检端点 HTTP 回归脚手架：为 `platform-admin` 建最小 HTTP 测试器，补「数据源不存在→404」「无 `tool:call`→403」两条（progress §7.9）。
- **C2** PG/MySQL 自省容器回归：`describe_table` 的 `comment` / `foreign_keys` / `estimated_rows` 的 testcontainers 用例（progress §7.10）。
- **C3** 让 testcontainers 集成测试在 Docker 环境实际跑通（progress §7.5）。
- **C4** 前端 e2e 恢复（progress §7.7）：补回 `package.json` 脚本 + `playwright install chromium` + `E2E_BASE_URL` 指向已起服务；是否纳入 CI 见 §5。✅ **已收口（2026-10-15）**：脚本已补回，且**已接入 CI 门禁**（PR `e2e-ci` + `backend-ci` 的 `container-tests`）；**PR #17 首跑：`e2e-ci` 通过、`container-tests` 端口问题已修复**，见 §5。
- **C5** 真机 / 真实 PostgreSQL 端到端验收：登录 → 建源（账号密码）→ 调用 → 审计 → 指标（optimization-plan §4.3）。

### E — UI 收口（P2）
- **E1** ✅ 组件层迁移剩余页面：`dashboard` / `settings` / `login` / `error` / `mcp-debug` / `mcp-tools` / `datasource/detail` 迁到 `AppListPage` / `AsyncState` / `StatusTag` 等共享层。**收口（M4-E，2026-10-15）**：复用页面增至 13，其余已属基线接入。
- **E2** i18n 收口：清零硬编码文案（`DataSourceForm` 的 `Vault` 等）。
- **E3** ✅ 页面打磨：数据源表单分组/分步、列表批量操作、仪表盘时间范围 + 下钻、审计详情抽屉 + 时间轴、骨架屏 / 空态 / 错误边界（optimization-plan §3.3）。**落地**：数据源列表与审计页空态（含 CTA）；**2026-10-15 复核**：上列「审计详情抽屉+时间轴 / 仪表盘时间范围+下钻 / 列表批量操作」在 main 已实现；本批另补「仪表盘空数据引导+错误条、审计页导出进度、数据源列表『刷新健康』」。
- **E4** ✅ 响应式与可访问性：窄屏适配、键盘可达、对比度检查。**本批落地**：`AppListPage.scrollX` 横向滚动、登录/工具页窄屏布局、工具项键盘可达 + 焦点描边、对比度 token 达 WCAG AA（详见 `progress.md §4`）。

---

## 3. 交付顺序与依赖

```
D1/D2/D3  文档（立即，无依赖）
F1        协议决策（独立；不决策则 A/B 的"对外可用性"叙事不成立）
A1 → A2   凭证收尾（同 crate 串行）
C1/C2/C3  测试脚手架（建议先于 B2 的回归）
B1        用户管理前端页（独立，可并行）
B2        daily_quota：core → 迁移 → gateway（串行）
E1 → E2 → E3/E4   UI（按页面切分可并行）
B3 / B4   低优先，最后
```

**建议里程碑**
- **M1（文档 + 凭证收尾）**：D1–D3 + A1–A2。
- **M2（质量守护）**：C1–C3（+ 真实 PG 的 C5）。
- **M3（功能补齐）**：B1 + B2（+ B3）。
- **M4（UI 收口）**：E1–E4；C4 视决策纳入。

---

## 4. 硬约束（文件 owner，参考 interfaces §14）

- **凭证改造串行**：`platform-datasource/src/crypto.rs`、`platform-storage/migrations/`、`platform-admin` handlers、`DataSourceForm/index.vue` 同一时间只能一个 owner。
- `platform-core/src/policy.rs` 与 `grants.rs` 单一 owner（B2 的配额判定与现有权限/策略同源）。
- 前端「一个新页一个 owner」；`router`、`i18n` 语言包、`api/` 为多任务共用文件 → 由单独 owner 统一合入，避免并发覆盖。
- 触碰冻结契约（`interfaces.md`）的改动：**先更新契约并冻结，再动代码**。

---

## 5. 需用户决策 / 待确认

1. ~~**F1 协议兼容**走 A（维持）/ B（换 SDK）/ C（自研适配）？~~ → 📄 已出简报 `docs/f1-protocol-options.md`：建议**维持 A**（`rmcp` 迁移作触发式后备）；**待你最终认可**后收口。
2. **B4 多租户管理 UI** 是否本阶段做（还是继续引导 + CLI）？
3. ~~**C4 e2e** 是否纳入 CI 门禁（还是仅本地 / 真机手动跑）？~~ → ✅ **已采纳（2026-10-15）**：PR 门禁新增 `e2e-ci` 与 `container-tests`；PR #17 首跑 `e2e-ci` 通过，`container-tests` 端口问题已修复。
4. **D1–D3 文档修正**是否立即执行（我建议立即，成本极低且当前 progress.md 有实质遗漏）。
