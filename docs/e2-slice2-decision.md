# E2 切片 2：跨租户治理视图（决策单）

> 状态：**已拍板（2026-10-29）并已交付**——契约 `interfaces.md §29`（#131）、后端（#131）、前端平台页（#133）；后续又由 §30 支持访问补上排障能力。本文件保留为决策记录，实施细节以契约为准。
> 上游：`docs/dev-plan-v4.md` §4 E2（跨租户治理 + 权限试算）/ §9 待决策 2。
> 前置：E2 切片 1（权限试算，`interfaces.md §27`）已交付，跨租户治理当时明确留待决策。

## 0. 结论

| # | 待定 | 结论 |
|---|---|---|
| D1 | 做不做、做到哪 | 做**只读汇总 + 强制审计**；**不做**租户内资源明细 |
| D2 | 挂在哪 | 新增独立命名空间 `GET /api/v1/platform/tenants/overview`；**不给既有端点加 `?tenant=` 覆写** |
| D3 | 谁有权 | 复用既有平台运维护栏 `authorize_operator`（`tenant:manage` + 调用者租户 == `default`）；**不新增权限点** |
| D4 | 怎么留痕 | 复用 `admin_changes`（`action=platform.tenant_overview`、`reversible=false`）；**不新建表、不加迁移** |

一句话：**把「平台运维能看什么」收敛成一条路由、九个字段、一条审计记录**，其余一概不开。

## 1. 事实基线（已核实，非引用文档）

| 事实 | 证据 | 对本决策的影响 |
|---|---|---|
| 数据面对**所有角色**（含 `admin`）做租户硬隔离 | `interfaces.md §18.1`；`platform-gateway` 先判 `handle.tenant_id == ctx.tenant_id` 再授权 | 本切片不碰数据面，P0-1 不动 |
| 管理面**默认**按租户隔离 | `platform-admin/src/handlers/datasource.rs:54` `.list_by_tenant(&ctx.tenant_id, …)`；`users` / `api-keys` / `audit` / `usage` / `column-masks` 同形 | 跨租户读取面目前极窄，可数 |
| 唯一的跨租户读取面是租户清单/元数据 | `router.rs` 中 `GET /tenants`、`POST /tenants`、`GET/PATCH/DELETE /tenants/{id}` | 「平台运维」概念已存在，无需发明 |
| 该面的守卫已封装 | `handlers/tenants.rs:86` `authorize_operator`：`authorize(TenantManage)` + `ctx.tenant_id == state.default_tenant` | D3 直接复用，不引入新机制 |
| 契约措辞宽于实现 | §18.1「管理面可以「看所有租户」，数据面不行」今天只兑现到租户清单/元数据，**不含租户内资源** | 实现 2a 时同批收紧措辞（`§14.1 #9` 反向漏记） |
| 租户级计数已有单租户实现 | `TenantRepo::cascade_counts`（级联删除预览）：datasources / users / api_keys / external_mcp_targets / tool_usage_daily … | 表清单可参考，**不复用**：它是逐租户查询，用在列表上就是 N+1 |
| 「用量」口径已冻结 | §24.2：唯一来源 `tool_usage_daily`，只计成功进入治理层的调用（限流/拒绝/404 不计） | 汇总视图沿用同一口径，避免出现第二套「用量」定义 |

## 2. 三个选项

| 维度 | A 不做 | B 只读汇总 + 审计（**选定**） | C 明细开放 |
|---|---|---|---|
| 运营能回答 | 只能进库 | 「这个租户在不在用、规模多大、最近谁改过」 | 还能看具体数据源/用户/配置 |
| 改造面 | 0 | 新增 1 个模块 + 1 条路由，**既有 handler 一行不改** | 既有 ~30 个 handler 全部引入「目标租户」语义并重新校验 |
| 风险形状 | 无新风险，也无新能力 | 泄露面 = 平台元数据**计数**，无客户数据/配置/凭证 | 一次漏判 = 跨租户读；正是 P0-1（`20b9071`）修过的形状 |
| 回滚 | — | 删一个模块 + 一条路由；不涉及数据迁移 | 需逐个 handler 回退，且回退期间难以确认哪条漏了 |
| 额外成本 | 0 | 无迁移、无新表、无新权限点 | 每租户守卫清单 + 大量回归 |

**为什么不选 A**：`/tenants` 已经给了默认租户 admin 跨租户清单，运营的下一个问题必然是「这个租户在不在用、有没有异常」。拒绝做不会让能力消失，只会把它推到无审计的 `psql` 上——那才是真正不可追溯的跨租户读。

**为什么不选 C**：明细开放等于让每个既有 handler 都支持「以甲租户身份读乙租户」，恰好是 P0-1 修掉的形状，而收益（排障）可以用更窄的 **support-access**（限时 + 只读 + 双人复核）单独设计，不在本切片。

## 3. 决策与理由

### D1 — 只读汇总，九个字段封顶

每租户只返回：`tenant_id` / `name` / `created_at` / `datasources` / `users` / `api_keys` / `mcp_targets` / `usage.calls` / `last_admin_change_at`。

- 这些全是**平台元数据计数**：规模、活跃度、最近治理动作。没有数据源配置、没有凭证、没有用户名、没有查询结果。
- 代价（明确接受）：要排查某租户的具体数据源或用户，仍需 support-access 或库操作。

### D2 — 独立命名空间 `/api/v1/platform/*`

- 跨租户面收敛成**一个模块、一条路由**：可枚举、可 review、可整体 revert。
- 既有 handler 零改动 ⇒ P0-1 的既有用例保持绿，回归风险为 0。
- **弃用** `?tenant=` 覆写 `ctx.tenant_id`：改造面 30+ handler，review 无法穷举「哪条漏了守卫」。
- 命名保留：`/api/v1/platform/*` 只放平台级**只读**能力；写操作永不进该命名空间。

### D3 — 复用 `authorize_operator`，§21 词表维持 9 个权限点

- 该 guard 今天已经守着跨租户**删除租户**这类破坏性操作；只读汇总不可能比它更危险。
- 双锁语义保持：先 `authorize(TenantManage)`，再 `ctx.tenant_id == default_tenant`。因此即便有人用 `role_grants` 给非 default 租户的 operator 显式授予 `tenant:manage`，也拿不到平台视图。
- **弃用**新增 `platform:read`：要改 §21 词表、前端权限名、现网 `role_grants` 语义与一堆测试，安全收益为零。

### D4 — 复用 `admin_changes` 留痕

- 每次调用写一行：`action = platform.tenant_overview`、`target = NULL`、`after = {"days": n, "scope": "all"}`、`reversible = false`。
- `reversible=false` 是现成的「记录但拒绝回滚」机制（`handlers/admin_changes.rs:93` 直接 400），不需要新表、新迁移、新查询端点。
- **弃用**写 `audit_logs`：那张表是 MCP **调用**日志，E1 `replay capture` 与审计页都按 `tool_name` 解释，塞运维读会污染语义（还会被 capture 当成不可回放工具跳过）。
- **弃用**新建 `platform_reads` 表：多一次迁移 + 一套 repo + 一个查询端点，换不来额外价值。
- 副作用（需一并处理）：`GET /api/v1/admin-changes` 会多出 `platform.tenant_overview` 行；2b 前端变更页按 `action` 前缀区分文案（读操作不显示「回滚」）。

## 4. 契约形状（草案，待 2a 冻结为 `interfaces.md §29`）

`GET /api/v1/platform/tenants/overview?days=<1..=90>&page=&page_size=`
权限：`authorize_operator`（见 D3）。

```json
{
  "days": 7,
  "from": "2026-10-23",
  "to": "2026-10-29",
  "items": [
    {
      "tenant_id": "default",
      "name": "Default",
      "created_at": "2026-10-01T00:00:00Z",
      "datasources": 3,
      "users": 5,
      "api_keys": 2,
      "mcp_targets": 1,
      "usage": { "calls": 120 },
      "last_admin_change_at": "2026-10-29T08:00:00Z"
    }
  ],
  "total": 1,
  "page": 1,
  "page_size": 20
}
```

- **字段白名单固定**为上面 9 个（外加分页四件套）；新增字段必须先改契约，由键集用例守（见 §6 反向用例 3）。
- `days` 同 §24.1：非整数或不在 `1..=90` ⇒ **400**，缺省 7；`from` / `to` 为 UTC 日期，`to` = 今天。
- `usage.calls` 口径同 §24.2：`tool_usage_daily` 求和，限流/拒绝/404 **不计**。
- 排序 `tenant_id ASC`（主键，稳定），分页按 §2 的 `{items,total,page,page_size}`。
- 无数据 ⇒ `items=[]`、`total=0`（不是 404）。
- 实现：5 条 `GROUP BY tenant_id` 聚合查询（datasources / users / api_keys / external_mcp_targets / tool_usage_daily）+ 1 条 `MAX(created_at)` 分组，Rust 侧按 `tenant_id` 合并，**不做 N+1**。

## 5. 威胁模型

| 场景 | 能拿到 | 拿不到 | 阻断点 |
|---|---|---|---|
| 非 default 租户的 admin 直接打端点 | 403 | 任何汇总 | `authorize_operator` 的 `ctx.tenant_id == default` |
| default 租户 operator 被显式授予 `tenant:manage` | 汇总（与「可删租户」同级） | 同上 | **明确接受**：权限与既有租户 CRUD 一致 |
| 拿到汇总的运营 | 各租户规模、调用量、最近变更时间 | 配置、凭证、用户名、任何查询结果 | 字段白名单 + 键集用例 |
| 数据面调用者（MCP / `/api/v1/mcp/*`） | 无变化 | — | P0-1 既有用例回归 |

不泄露的判据是**字段集**，不是「没写进文档」：新增字段必须同时改契约并改键集快照，否则用例变红。

## 6. 分期与验收

**2a（后端 + 契约，一个 PR）**：冻结 §29 → 收紧 §18.1 措辞 → handler + 聚合 + 留痕 + 真 PG 用例 + 反向用例。
**2b（前端，一个 PR）**：「平台」页（汇总表 + `days` 选择 + 空态 + 403 提示）；变更页区分读/写 `action` 文案。
**3（推迟，需另行决策）**：support-access（限时 + 只读 + 双人复核），用于真正的排障场景。

反向用例（去掉改动就变红）：

1. `overview_requires_default_tenant` —— 把守卫换成 `state.authorize(ctx, TenantManage)` ⇒ 租户 B 的 admin 得到 200，用例红。
2. `overview_is_audited` —— 删掉 `admin_changes` 写入 ⇒ 查不到 `platform.tenant_overview` 行，用例红。
3. `overview_exposes_only_allowlisted_fields` —— 往响应塞任何明细字段（如 `datasources_detail`）⇒ 键集快照红。
4. `overview_usage_matches_tool_usage_daily` —— 把 usage 改成读 `audit_logs` ⇒ 计数含被拒调用，用例红。
5. 回归：P0-1 双租户用例（B 的 `tools/list` 不含 A 的数据源）保持绿 ⇒ 证明本切片没碰数据面。

真 PG 最低用例集：跨租户计数正确（造 3 个租户、各 2 数据源）／`days` 边界 400／无数据返回空数组／留痕行 `reversible=false` 且回滚 400。

## 7. 非目标

- 租户内资源明细、配置、凭证、查询结果的跨租户读取。
- 跨租户写（除既有租户 CRUD）。
- 数据面任何形式的放宽；`interfaces.md §18.1` 的判定顺序不变。
- 新权限点、新表、新迁移、缓存或预聚合。
- 平台级独立「用量」页面（§24 已有租户内用量页）。

## 8. 未决（不阻塞 2a）

- 2b 页面落位：新增一级菜单「平台」 vs 挂在「租户」页顶部。默认**新增一级菜单**，只对 default 租户 admin 可见。
- 是否加「异常率」维度：`tool_usage_daily` 不含错误计数，要加需先扩表（属于 §24 口径变更），默认**不做**。
