# DataAIGateway 开发计划 v4（可信接入与数据面治理）

> 制定日期：2026-10-27 · 基线：`main@b7274d2`
> 定位：v3 的 15 条已全部收口（M5–M9 + BE5 真实轮换 E2E + SBOM/安全门禁 + Helm/HPA + 迁移 Job + k8s 静态校验）。**v4 不再铺新功能面**：先把「已经能被利用」的地基问题修正，再补治理纵深与可售性。
> 来源：五视角并行只读分析（后端/MCP、前端/体验、安全/合规、运维/可观测、产品/生态），主管逐条复核。
> 证据标注：**已验证** = 本批读码核对过（附 `路径:行号`）；**待复核** = 分析结论，实施前须再核。

---

## 0. 一句话结论

平台「从 0 到可用」已经成立，但**三处接线或校验缺失让已建成的能力不成立**：跨租户数据面没有隔离、Agent 没有独立身份（只能借人的 JWT）、外部 MCP 联邦是死代码。这三条不修，后面的功能都是在不牢的地基上加东西。

## 1. 现状核对（已验证）

| # | 事实 | 证据 |
|---|---|---|
| 1 | 登录恒发空 `datasource_ids`，而 `allows_datasource` 对空数组直接放行 | `platform-admin/src/handlers/auth.rs:142`（`Vec::new()`）→ `platform-core/src/types.rs:307-311` |
| 2 | `tools/list` / `tools/call` 只按 `grants` 过滤，`registry.ids()` 是**全租户**集合，`DataSourceHandle` 连 `tenant_id` 字段都没有 | `platform-mcp-server/src/tools.rs:222-263`、`platform-datasource/src/registry.rs:16-26` |
| 3 | 同一个数据源，admin REST 按租户过滤，MCP 路径不按租户过滤（两边口径相反） | `platform-admin/src/handlers/datasource.rs:53` vs 上一条 |
| 4 | MCP 端口只装配 JWT 鉴权；`ApiKeyAuth` 已实现但注释写着「Wire this in platform-server」 | `platform-server/src/main.rs:268`、`platform-gateway/src/middleware/api_key.rs:69` |
| 5 | 管理面没有任何 api-key 路由（`ADMIN_ROUTES` 共 35 条，无 `api_keys`） | `platform-admin/src/router.rs:105-143` |
| 6 | `FederationBackend` 全仓无实例化，MCP 只装了数据源后端 | `platform-server/src/main.rs:205-210`、`platform-gateway/src/lib.rs:27` |
| 7 | `GET /api/v1/health` 恒返 `{"status":"ok"}`，k8s 的 readiness/liveness 都指向它 | `platform-server/src/main.rs:307-310`、`deploy/k8s/deployment.yaml:137-152` |
| 8 | `pending_migrations()` 只查「库落后于二进制」，**库比二进制新时返回空** | `platform-storage/src/lib.rs`（`pending_versions` 只做 embedded − applied） |
| 9 | 审计没有失败原因字段，`status` 只有 `ok` / `error` / `denied` 这类标签 | `platform-storage/src/audit.rs:18-29` |
| 10 | `tool_usage_daily` 只在配额判定里读写，没有任何用量查询/展示接口 | `platform-storage/src/quota.rs:35,56` |
| 11 | `.env.example` 默认 `JWT_SECRET=change-me`，配置只校验「非空」 | `.env.example:5`、`platform-core/src/config.rs:222` |
| 12 | 登录限速的 key 是 peer IP；nginx 转发 `X-Forwarded-For` 但后端不读 | `platform-admin/src/handlers/auth.rs:117`、`deploy/nginx.allinone.conf:31` |
| 13 | 前端类型里没有 `daily_quota`（后端 DTO 已有，能力不可达） | `frontend/src/types/*.ts` 无命中；后端 `platform-admin/src/dto.rs:575` |
| 14 | OAuth2 / JWKS 中间件已实现但未接线，MCP 与 admin 都只认平台 JWT | `platform-gateway/src/middleware/oauth2.rs`、`main.rs:268` |

## 2. P0（M10：先把地基打正）

### 2.1 P0-1 租户硬边界（M · **最高优先**）

- **现状**：见 §1 #1–#3。B 租户用户（无显式 grant 时走回退矩阵）可以对**任意**数据源 id 调工具、读资源；`registrar` 里的 handle 不带租户身份，任何一层都没法兜底。
- **做法**：
  1. `DataSourceHandle` 增加 `tenant_id`（数据已存在 `datasources.tenant_id`，迁移 001 就有，无需改表）；
  2. `DatabaseTools::list/call` 与 `McpCatalog::visible` 在**授权之前**先做 `handle.tenant_id == ctx.tenant_id` 硬校验；
  3. `allows_datasource` 的空数组语义改为「本租户全部」，并在契约里写清；
  4. admin 角色的跨租户查看保留（运维需要），但必须显式、且后续并入审计（见 A1）。
- **风险**：`tools/list` 结果变化会影响前端快照与既有 e2e（多为放宽→收紧，可能撞到用例假设）；联邦工具未来同样要带租户维度。
- **验收**：双租户 PG 用例 —— 租户 B 的 `tools/list` 不含 A 的 `ds_*`；直呼 A 的工具得 403/404；`resources/read db://a/tables` 403；**把硬校验去掉后该用例必须失败**（反向验证）。

### 2.2 P0-2 Agent 独立身份：API Key 全链路（M）

- **现状**：见 §1 #4–#5。`api_keys` 表、`ApiKeyRepo`、`hash_api_key`、`ApiKeyAuth` 中间件都已存在，但没有任何签发/吊销入口，MCP 端口也不接受 API Key → Agent 只能拿人的账号密码换 JWT（TTL 3600、无 refresh）。
- **做法**：
  1. 管理面新增 `GET/POST /api/v1/api-keys`、`DELETE /api/v1/api-keys/{id}`（只回显前缀与创建时间，明文只出现一次）；
  2. `platform-server` 把 `ApiKeyAuth` 接进 MCP 的 `CompositeAuth`（JWT + API Key 并存，JWT 仍用于管理面）；
  3. CLI 补 `platform-cli api-key issue/revoke`，供无 UI 场景；
  4. 前端 `/api-keys` 页（列表/新建/吊销，与 `users` 页同构）。
- **风险**：契约要冻结（头名、前缀格式、错误码），见 §9 待决策 1；存量只读路径不涉及。
- **验收**：用新签的 key 直连 MCP 端口 `tools/list` 成功；吊销后立即 401；key 的 `tenant_id` 生效（跨租户仍被 P0-1 拦住）；明文不落日志/不回显。

### 2.3 P0-3 外部 MCP 联邦接线（S/M）

- **现状**：见 §1 #6。`/mcp/external` 能增删目标，但 `FederationBackend` 从没被装进路由，登记后 `tools/list` 永远不变；`auth_ref` 落库后无人消费。
- **做法**：
  1. `main.rs` 增加 `FederationBackend` 作为第二个 backend，启动时 `refresh()`；
  2. 新增/删除外部目标时触发 `refresh()`（或用 30s 对账，复用数据源池的模式）；
  3. 每次调用复用长连接（现在每次 `connect → shut_down`，多一次 TCP+TLS）；
  4. `auth_ref` 要么接上出站鉴权，要么从 DTO 删除——不留「看起来支持」的字段。
- **风险**：联邦工具不受 SQL 守卫约束，必须单独给结果大小/超时/限流预算；目标名与数据源 id 可能同名，需要前缀消歧。
- **验收**：本地起一个 echo MCP，`tools/list` 出现 `<target>_echo` 且可调用；删除目标后工具消失；超时/断连不影响本地工具。

## 3. 治理纵深（M11）

> **2026-10-29 状态：本节 9 条已全部交付**（B1/B2 → §7 #18/#19；C2/A4/D2 → #27/#28/#29；B3 → #53；C3 → #52；D1 → #54；D4 → 2026-10-28 批次）。下表是**立项当日的问题描述**，保留作历史背景，**不再是待办**；「待复核」是当时的核对状态，不是现在的结论。

| 编号 | 条目 | 价值 | 量 | 证据 / 备注 |
|---|---|---|---|---|
| B1 | **`allowed_schemas` 真生效** | 现在只有 3/6 工具校验；`execute_query` 直接进 adapter，`search_schema`/`list_schemas` 无过滤（待复核） | S | 在 `Guard` 加 relation 访问器；`pg_catalog`/`information_schema` 默认拒 |
| B2 | **结果集治理** | 三方言都用 `fetch_all` 再截断；数组型结果不受 `max_bytes` 约束（待复核） | M/L | 优先流式累计行/字节，避免改写 SQL（见 §9 待决策 3） |
| B3 | **查询成本治理** | ~~policy 超时只包在 tokio 外层~~ **2026-10-29 复核**：PG 已有 `SET LOCAL statement_timeout`、MySQL 已有 `MAX_EXECUTION_TIME` 提示（清单描述过时）；真实缺陷是 MySQL 兜底会把超时错误当成「不能包装」而原样重跑 | S | 已修（`interfaces.md §32`，`progress.md` §7 #53）；SQLite 无语句级超时，作为非目标写明 |
| C2 | **回滚守卫 + `db status`** | 库比二进制新时静默启动（§1 #8 已验证） | S | 加 `unexpected_applied()`，非空即拒启 + 逃生开关 |
| C3 | **真自检 + 探针分离** | `/health` 恒真，DB/密钥全挂仍 Ready（§1 #7 已验证） | S/M | 新增 `/api/v1/system/check`（db/schema/密钥/池/归档目录），readiness 改指它 |
| A4 | **入口硬化 bundle** | 默认弱密钥 + 限速 key 恒 127.0.0.1（§1 #11–#12 已验证） | S | 拒占位符、信任代理链、CSP/HSTS 响应头 |
| D2 | **审计可读性** | 列里是 `user_id` UUID、无数据源筛选、失败无原因（§1 #9 已验证） | S/M | DTO 补 username、加 datasource 筛选、补 `error_reason` |
| D1 | **仪表盘统计语义** | 平均值/趋势据称是浏览器按 ≤500 条审计现算（待复核） | S/M | 要么后端聚合端点，要么把口径写清楚 |
| D4 | **已交付能力可达** | `daily_quota` 后端有、前端无（§1 #13 已验证）；`per_datasource_qps=0` UI 设不了 | S | 最小改动、收益直接 |

## 4. 可售性与合规（M12）

> **2026-10-29 状态：本节 8 条已全部交付**（A1 → §7 #30/#34/#35；A2 → #31；A3 → #36；B4 → #37/#40/#48；C1 → #38；E1 → #42/#43；E2 → #39/#44/#45–#47/#50–#51；E3 → #36）。同 §3：下表是立项当日的问题描述，**不再是待办**。

| 编号 | 条目 | 价值 | 量 |
|---|---|---|---|
| A1 | **管理员变更审计 + 回滚** | 回答「谁改了权限、能不能回滚」；目前 admin 写操作零审计（待复核） | L |
| A2 | **权限点拆分 + 防自提权** | users/roles/settings 共用 `settings:manage`；改角色不禁止改自己（待复核） | M |
| A3 | **令牌吊销/降权即时生效** | 止损从 1 小时降到秒级；需共享存储（多副本） | M |
| B4 | **敏感字段 / 列级脱敏** | PII 裸奔是采购门槛；列策略 + 结果掩码 + 审计记列 | L |
| C1 | **备份 / 恢复** | 目前完全没有：CLI 无 dump、镜像无 pg 客户端、无 runbook（CLI 部分已验证） | L |
| E1 | **审计 → 回归用例集** | 把真实调用固化为可回放用例，改 schema/策略后出 diff | L |
| E2 | **跨租户治理 + 权限试算** | 平台管理员集中治理；「某用户能做什么」可预览 | L |
| E3 | **用量与价值可见** | `tool_usage_daily` 只写不读（§1 #10 已验证） | M |

## 5. 优先级与里程碑

| 里程碑 | 内容 | 主题 | 出口标准 |
|---|---|---|---|
| **M10** | P0-1 → P0-2 → P0-3 | 地基 | 双租户越权用例转绿且反向必红；API Key 可签发/吊销/直连 MCP；联邦目标真实出现在 `tools/list` |
| **M11** | B1 → B2 → C2 → C3 → A4 → D2 → D4 | 治理纵深 | 每条都有「去掉改动就红」的用例；契约变更先落 `interfaces.md` |
| **M12** | A1 / A2 / A3 / B4 / C1 / E1–E3 | 可售性 | 备份恢复演练通过；脱敏可演示；管理员变更可追溯 |

> 排序原则：**能被利用的 > 会误导的 > 不好用的 > 锦上添花的**。M11 内部的 B1/B2 触同一批文件（adapter + guard），必须串行。

## 6. 依赖与串行约束

- **P0-1** 触 `platform-datasource/registry.rs`、`platform-mcp-server/{tools,catalog}.rs`、`platform-core/types.rs`，并需改 `interfaces.md §11`（租户硬边界措辞）→ **先改契约再动码**。
- **P0-2** 触 `platform-admin/{router,handlers}`、`platform-gateway/middleware`、`platform-server/main.rs`、前端新增页；与 **A3（令牌吊销）同源**（都改鉴权链），串行。
- **B1 / B2 / B3** 同触 `sql_guard.rs` 与三个 adapter → 串行，且**必须用真库回归**（方言差异）。
- **D1 / D2** 共用 `audit` 页与 `dashboard` → 同一 owner。
- **C1（备份）** 若要把 `pg_dump` 打进镜像，会同时动 `deploy/Dockerfile.allinone` 与安全扫描口径（trivy 会看到新包）→ 与镜像批次一起排。

## 7. 验收口径（DoD）

1. **反向用例强制**：凡是「阻断/过滤/校验」类改动，必须有一条「把校验去掉就变红」的测试（沿用本仓 FE1/NULL 排序、HPA+RWO 守卫的做法）。
2. **真实依赖**：涉及租户、SQL、凭证的用例进 `db-tests`（真 PG16），不用 mock 顶替。
3. **契约先行**：改 `interfaces.md` 冻结的段落（§2.1 / §4.1 / §6 / §10.2 / §11.1 / §17）必须先改契约并说明兼容性。
4. **可观测**：新增后台任务或治理点必须带指标或日志埋点，否则不算完成。

## 8. 明确不做（本阶段）

1. **不为兼容旧 MCP 协议迁 `rmcp` 或自研 JSON-RPC 层**：瓶颈在工具表达力（分页/结构化 EXPLAIN/错误码），不在协议版本。
2. **不做跨源联邦 JOIN / 语义层（metrics 建模）**：数据移动、方言差异、权限交叉三件事叠加，且 P0-1 的隔离刚做。
3. **不继续堆前端「二次确认」**：高危操作的安全价值在服务端审批（A1/A2），不在弹窗。
4. **不引入 Redis / 全链路 Tracing / 多活**：当前规模下运维成本大于收益；限流保持单进程，多副本只在 HPA 场景提示取舍。

## 9. 待决策

1. **API Key 的传输方式**：~~`Authorization: Bearer sk_...` 还是独立 `X-API-Key` 头？~~ **2026-10-28 已决**：`Authorization: Bearer pk_...`，MCP 端口按 `pk_` 前缀路由到 API Key 校验、其余走 JWT（`interfaces.md §18.2`；计划原文的 `sk_` 只是占位）。
2. **租户硬边界下的跨租户运维**：admin 是否保留「看所有租户」的能力？~~建议保留 + 强制审计~~ **2026-10-29 已决策**：保留，但收敛为「只读汇总 + 强制审计」——独立命名空间 `/api/v1/platform/*`、复用 `authorize_operator` 与 `admin_changes`、不做租户内明细，见 `docs/e2-slice2-decision.md`（2a 冻结 `interfaces.md §29`）。
3. **结果集治理路线**：~~改写 SQL 注入 `LIMIT` vs 流式读取提前中断~~ **2026-10-28 已决**：选**流式读取、到上限即停**（不改写 SQL），见 `interfaces.md §19.1` 与 §7 #19。
4. **备份目标**：~~本地卷 / S3 / 两者~~ **2026-10-29 已决**：**本地卷 + 目录**，形态为 CLI（`platform-cli db backup/restore`）+ 外部 cron/CronJob 调用；S3 直传、PITR、定时备份列入 `interfaces.md §26.6` 非目标，需要时再单独立项。
5. **脱敏粒度**：~~列级标签 vs 正则脱敏~~ **2026-10-29 已决**：**列级**（`column_masks`，按列名、大小写不敏感、fail-closed），见 `interfaces.md §25`；正则脱敏未采用（易漏、无法按列治理）。

## 附录 A：五视角摘要

| 视角 | 一句话结论 |
|---|---|
| 后端 / MCP | 治理参数齐全但只挂在 `tools/call`；schema 白名单只覆盖一半工具；联邦与 stdio 未装配 |
| 前端 / 体验 | 列表页已统一，但「已交付能力不可达」（daily_quota）、审计不可读、详情页是死胡同 |
| 安全 / 合规 | 最大风险是跨租户数据面 + 管理员面零审计 + 默认弱密钥 |
| 运维 / 可观测 | 没有备份恢复与回滚契约；health 恒真；指标缺租户维度 |
| 产品 / 生态 | 用户第二天回来的理由是「用量/价值可见」与「自助接入」，两者都缺；护城河在元数据治理与回放用例 |

## 附录 B：证据索引（本批核对过的文件）

`platform-admin/src/{handlers/auth.rs,handlers/datasource.rs,router.rs,dto.rs}`、`platform-core/src/{types.rs,config.rs,grants.rs}`、`platform-mcp-server/src/tools.rs`、`platform-datasource/src/registry.rs`、`platform-storage/src/{lib.rs,audit.rs,quota.rs}`、`platform-server/src/main.rs`、`platform-gateway/src/{lib.rs,middleware/*}`、`frontend/src/types/*`、`deploy/{nginx.allinone.conf,k8s/deployment.yaml}`、`.env.example`。
