export type DataSourceType = 'postgres' | 'mysql' | 'sqlite'
export type DataSourceStatus = 'enabled' | 'disabled'

/** 凭证引用（见规格书 BE-02 / BE-14），禁止明文存储 */
export interface CredentialRef {
  type: 'env' | 'vault' | 'k8s' | 'inline'
  var?: string
  path?: string
  key?: string
  namespace?: string
  name?: string
  value?: string
}

export interface PoolConfig {
  max_connections?: number
  min_connections?: number
  acquire_timeout_secs?: number
  idle_timeout_secs?: number
}

export interface DataSource {
  id: string
  tenant_id?: string
  name: string
  db_type: DataSourceType
  host?: string
  port?: number
  database?: string
  username?: string
  credential_ref: CredentialRef
  pool_config: PoolConfig
  readonly: boolean
  allowed_schemas: string[]
  status: DataSourceStatus
  created_at?: string
  updated_at?: string
}

export interface TestConnectionResult {
  success: boolean
  latency_ms?: number
  message?: string
}

export interface DataSourceHealth {
  datasource_id: string
  healthy: boolean
  latency_ms?: number
  checked_at?: string
}
