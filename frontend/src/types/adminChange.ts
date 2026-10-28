/** 管理员变更记录（`docs/interfaces.md` §22）。 */
export interface AdminChange {
  id: number
  tenant_id: string
  actor_user_id?: string | null
  actor_role: string
  /** `user.create` / `user.role` / `user.delete` / `role_grants.replace` / `settings.update` / `admin_change.rollback`。 */
  action: string
  target?: string | null
  before?: unknown
  after?: unknown
  reversible: boolean
  rolled_back_at?: string | null
  created_at: string
}
