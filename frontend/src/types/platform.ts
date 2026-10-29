/**
 * 平台跨租户治理视图（`docs/interfaces.md` §29，2026-10-29 冻结）。
 *
 * 形状即 `GET /api/v1/platform/tenants/overview` 的 `data`：九个字段封顶，
 * **只有计数**——没有数据源 / 用户 / 密钥 / 联邦目标的身份信息。加字段属于契约
 * 变更（§29.3），不是实现细节。
 */
export interface TenantOverview {
  tenant_id: string
  name: string
  created_at: string
  datasources: number
  users: number
  api_keys: number
  mcp_targets: number
  /** 与 §24.2 同口径：只计成功进入治理层的调用。 */
  usage: { calls: number }
  last_admin_change_at: string | null
}

export interface TenantOverviewPage {
  days: number
  from: string
  to: string
  items: TenantOverview[]
  total: number
  page: number
  page_size: number
}
