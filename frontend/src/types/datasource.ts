export type DataSourceType = 'postgres' | 'mysql' | 'sqlite'
export type DataSourceStatus = 'enabled' | 'disabled'

/** 凭证引用（见规格书 BE-02 / BE-14 与 interfaces.md v2 §9.2）。
 *  type=encrypted 时服务端只回「引用形状」；密文/密钥版本不经响应下发。 */
export interface CredentialRef {
  type: 'env' | 'vault' | 'k8s' | 'inline' | 'encrypted'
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

/** SSH 跳板机（interfaces.md §46.1）。响应里只有非密字段；密钥永不回传。 */
export interface SshTunnel {
  host: string
  port?: number
  user: string
  auth: 'password' | 'private_key'
  host_key_sha256?: string
  connect_timeout_secs?: number
  keepalive_secs?: number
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
  /** 允许特权写工具 `execute_statement`（interfaces.md §20.2；要求 `readonly = false`）。 */
  write_enabled?: boolean
  allowed_schemas: string[]
  /** 自由文本标签，统一小写存储（interfaces.md §36）。 */
  tags?: string[]
  status: DataSourceStatus
  /** 见 v2 §9.3：响应永不回传明文密码，仅标识是否已设置 */
  has_password?: boolean
  /** §46：跳板机配置（非密字段）；`null` = 直连 */
  ssh_tunnel?: SshTunnel | null
  /** §46：是否已存 SSH 密钥；密钥本身永不回传 */
  has_ssh_secret?: boolean
  created_at?: string
  updated_at?: string
}

/** 表单凭证方式：默认账号密码，env/vault/k8s 收进「高级」（v2 §13 / 决策 D2） */
export type CredentialMode = 'password' | 'env' | 'vault' | 'k8s'

/**
 * create / update 请求体（v2 §9.3）：
 * - `password` 为明文，仅入站；编辑时缺失或空串表示不修改已有密码
 * - 传 `password` 时由服务端加密并写入 `credential_ref(type=encrypted)`，前端无需构造
 */
export type DataSourcePayload = Partial<Omit<DataSource, 'credential_ref'>> & {
  credential_ref?: CredentialRef
  password?: string
  /** §46：`null` 显式清除隧道；缺省同样按清除处理（后端语义） */
  ssh_tunnel?: SshTunnel | null
  /** §46：只写入站字段，留空 = 沿用已存密钥 */
  ssh_password?: string
  ssh_private_key?: string
  ssh_private_key_passphrase?: string
}

/** 后端 `POST /api/v1/datasources/:id/test` 的返回，对应 core 的 `HealthReport`。 */
export interface TestConnectionResult {
  status: 'healthy' | 'unhealthy'
  latency_ms?: number | null
  /** 不健康时的原因（连接失败 / 凭证解析失败等）。 */
  error?: string | null
  checked_at?: string
  /** §48：best-effort 服务器版本；不可得时为 null。 */
  server_version?: string | null
}

export interface DataSourceHealth {
  datasource_id: string
  healthy: boolean
  latency_ms?: number
  error?: string
  checked_at?: string
  server_version?: string
}
