# SSH 隧道数据源 — 功能计划书

> 版本 v0.2 · 2026-11-10 · 状态：**契约已冻结，未开工**
> 契约：`docs/interfaces.md §46`（2026-11-10 冻结，PR #312）；计划书与契约冲突时**以契约为准**。
> 决策：Q1 不做（SSH 凭据 v1 只走加密列）、Q4 新增隧道专用业务码 `ssh_tunnel_unreachable`。
> 关联：`interfaces.md §8.1 / §9.2 / §9.4 / §20.2 / §45`、`progress.md §7`、`docs/optimization-plan.md`

## 0. 一句话

让管理员在创建 PostgreSQL / MySQL 数据源时指定跳板机（SSH），网关在进程内建隧道，
把只在跳板机之后可达的数据库纳入治理；密钥加密落盘、主机密钥强制校验、失败不回落直连。

## 1. 背景、目标、非目标

### 1.1 背景

当前数据源只支持「网关直连 `host:port`」（`platform-datasource/src/registry.rs:321` 的 `network_url`）。
真实客户环境的库几乎都在内网，仅跳板机可达；运营侧的绕行做法只有两种，且都被安全口径否决：

1. 把库端口暴露到公网 / 安全组放行网关出口 IP —— 扩大攻击面；
2. 让运维在网关主机上手工 `ssh -L` 常驻 —— 无审计、无租户归属、重启即断、密钥散落在进程管理器里。

本计划把「跳板机」变成数据源的一等属性，由网关托管隧道生命周期，纳入既有指纹-对账机制。

### 1.2 目标

| # | 目标 | 可验证表现 |
|---|---|---|
| G1 | 数据源可声明跳板机与认证方式 | `POST/PUT /api/v1/datasources` 接受 `ssh_tunnel`，非法形状 400 |
| G2 | 隧道由网关托管，随数据源生命周期启停 | 建源即通；改参数 30s 内重建；删/禁源即拆 |
| G3 | 密钥不落明文、不回显、可轮换 | 库里只有 AES-GCM 密文；DTO 只有 `has_ssh_secret` |
| G4 | 抗 MITM 与跳板滥用 | 主机密钥指纹不匹配即失败；出站只允许到配置的 `host:port` |
| G5 | 故障可定位，不与「DB 挂了」混淆 | 健康检查 error 带 `ssh_tunnel:` 前缀；隧道指标可查 |

### 1.3 非目标（本版明确不做）

| # | 不做 | 原因 / 后续 |
|---|---|---|
| N1 | 远端子进程 / 任意端口转发 / SFTP | 跳板机被攻破时的横向移动面；只做 `direct-tcpip` 单目标 |
| N2 | 多级跳板（ProxyJump / 链式） | v1 单跳；多跳留 §13 Q3 |
| N3 | SSH agent / Kerberos / 证书认证 | v1 只做 password + private key |
| N4 | 跨租户共享隧道 | 共享会破坏 §18.1 租户边界，且故障域耦合 |
| N5 | SQLite | 本地文件，无网络路径 |
| N6 | 动态端口转发、远端监听 | 无业务场景，纯风险 |

## 2. 现状核查（已按 §14.1 #10 `grep` / `ls` 核实）

```text
$ grep -rniE '\bssh\b|tunnel|jump ?host|bastion' backend frontend docs config
（无命中）
```

即：**SSH 隧道能力当前完全缺失，不是「部分就绪」**。可复用的既有机制如下：

| 能力 | 代码位置 | 现状 / 对本任务的约束 |
|---|---|---|
| 连接串构造 | `platform-datasource/src/registry.rs:321` `network_url` | 只拼 `scheme://user:pw@host:port/db`，无 TLS 参数；隧道需换成本地地址 |
| 池构建 | `registry.rs:251` `build_adapter` | PG / MySQL 各建一个池，读池与写池（§20.2）分别调用 |
| 写池装配 | `registry.rs:198` `register_from_spec_with_fingerprint` | 先建 write 池再建 read 池 ⇒ 隧道必须在这之前建立、被两者共用 |
| Spec | `platform-datasource/src/spec.rs:26` | 无 SSH 字段；`validate()` 只要求非 SQLite 源有 `host` |
| 指纹 | `spec.rs:137` `fingerprint` | 只收连接相关字段；新字段不进指纹 ⇒ 改配置永不重建（必须纳入） |
| 存储行 | `platform-storage/src/datasource.rs:18` / 写入 `:205` | 列显式枚举；迁移 001–020，无 ssh 列 |
| 凭证加密 | `platform-datasource/src/crypto.rs:190/218` | AES-256-GCM，**AAD = datasource_id**，单一用途 ⇒ 需加作用域防换位 |
| 管理面 DTO | `platform-admin/src/dto.rs:355/451/485` | 已有「入站明文 `password` / 出站 `has_password`」范式，SSH 密钥沿用 |
| 审计快照 | `platform-admin/src/handlers/datasource.rs:423` `change_snapshot` | 只记 `credential_kind`，新密钥字段同样必须排除 |
| 对账 | `platform-server/src/reconcile.rs:41` | 30s 一轮，单源建池超时 `POOL_OPEN_TIMEOUT=30s` ⇒ 握手预算必须更小 |
| 前端表单 | `frontend/src/views/datasource/components/DataSourceForm/index.vue`（433 行） | 无隧道字段；`types/datasource.ts` 需同步 |

## 3. 需求与验收标准

### 3.1 用户故事

- **US1** 平台管理员：新增一个只能经跳板机访问的 PG 库，填完跳板机信息后点「测试连接」即通，保存后列表显示健康。
- **US2** 安全管理员：确认跳板机凭据在库中加密、接口不回显、审计只记变更不记密钥；换跳板机需要重新录入凭据而不是被静默忽略。
- **US3** 运维：跳板机重启后隧道自愈，不需要重启网关；故障时健康详情能区分「隧道不通」与「数据库不通」。
- **US4** 开发者：不传 `ssh_tunnel` 的旧客户端行为完全不变。

### 3.2 验收标准（每条都要有对应用例）

| # | 验收 | 判定 |
|---|---|---|
| AC-1 | 建源时携带合法 `ssh_tunnel` + 凭据，保存后 `health.status=healthy` | 管理面 HTTP 用例（真 PG16 + 真 sshd 容器） |
| AC-2 | 目标库端口**不对宿主发布**，仅跳板可达时仍能 `list_tables` / 查询 | 容器用例：直连 `127.0.0.1:<未发布端口>` 失败，经隧道成功 |
| AC-3 | 主机密钥指纹不匹配 ⇒ 建池失败，健康 `unhealthy`，error 以 `ssh_tunnel:` 开头 | 容器用例（错指纹）+ 反向用例 |
| AC-4 | 隧道只对配置的 `host:port` 建 `direct-tcpip`；拒绝服务端发起的 `tcpip-forward` / `forwarded-tcpip` | 单测（策略函数）+ 容器用例（对未配置端口连接被拒） |
| AC-5 | 修改隧道参数（host/port/user/auth/指纹/密钥）后 ≤30s 自动重建；只改 `name` 不重建 | 单测：`fingerprint` 敏感性 + `needs_reload` |
| AC-6 | `GET /api/v1/datasources` 与 `/{id}` 不含密码/私钥/密文，只有 `has_ssh_secret` | 管理面 HTTP 用例断言 JSON 无敏感键 |
| AC-7 | 全局开关关闭时，带隧道的源**建池失败**（fail-closed），绝不回落直连 | 单测 + 一次进程级用例 |
| AC-8 | `db_type=sqlite` 且带 `ssh_tunnel` ⇒ 400 `invalid_argument`，`field=ssh_tunnel` | 单测 |
| AC-9 | 跳板机中途重启：现存池报错，隧道在重连预算内恢复，后续查询成功 | 容器用例（kill/start sshd） |
| AC-10 | 审计 `datasource.create/update` 的 before/after 快照不含任何密钥字段 | `platform-admin --test admin_changes_http` 扩展 |

## 4. 契约：`interfaces.md §46`（2026-11-10 已冻结，additive）

> **状态**：已由 docs owner 冻结（PR #312）。本节是**实现导读**，逐条对应 §46.1–46.9；
> 任何形状改动必须回到契约先行（CODEBUDDY.md §2），不得按本计划书自行扩字段。

### 4.1 语义约定（关键）

- `ssh_tunnel` 描述**跳板机**；数据源原有的 `host` / `port` 保持「数据库端点」语义，但改为
  **从跳板机视角解析**（可以是跳板机内网 DNS 名）。这样无需新增 `target_host` 字段，前端与旧数据不变。
- 隧道只在 `platform-server` 进程内监听 `127.0.0.1:<临时端口>`，**不监听 0.0.0.0**，不对外暴露。
- 未传 `ssh_tunnel`（含显式 `null`）= 直连，行为与今日完全一致。

### 4.2 出站形状（`DataSourceDto`）

```json
{
  "id": "ds-a", "db_type": "postgres", "host": "pg.internal", "port": 5432,
  "ssh_tunnel": {
    "host": "bastion.example.com",
    "port": 22,
    "user": "gateway",
    "auth": "password",
    "host_key_sha256": "SHA256:Ab3...",
    "connect_timeout_secs": 10,
    "keepalive_secs": 30
  },
  "has_ssh_secret": true
}
```

### 4.3 入站形状（`POST/PUT /api/v1/datasources`、`POST /api/v1/datasources/test`）

```json
{
  "ssh_tunnel": { "...": "同上（只读字段相同）" },
  "ssh_password": "明文，仅入站",
  "ssh_private_key": "-----BEGIN OPENSSH PRIVATE KEY-----...（PEM/OpenSSH 文本）",
  "ssh_private_key_passphrase": "可选"
}
```

- `auth=password` 时读 `ssh_password`；`auth=private_key` 时读 `ssh_private_key`（+可选 passphrase）。
- 更新语义与 `password`（§9.3）一致：**缺省或空串 = 沿用已存密钥**；显式换认证方式时必须同时给新凭据，否则 400。
- 响应永不回显这三个字段。

### 4.4 校验规则（400 `invalid_argument`，`details.field` 指明字段）

| 规则 | 失败示例 |
|---|---|
| `db_type=sqlite` + `ssh_tunnel` | 400 `field=ssh_tunnel` |
| `host` 非空、`port` ∈ 1..=65535、`user` 非空且 ≤64 字符 | 400 |
| `auth` ∈ {`password`,`private_key`} | 未知值 400 |
| `host_key_sha256` 匹配 `^SHA256:[A-Za-z0-9+/]{43}$` | 缺失或格式错 400（**除非**开了不安全开关） |
| `connect_timeout_secs` ∈ 1..=10（必须小于 30s 建池超时） | 超界 400 |
| `keepalive_secs` = 0 或 10..=300（0=关闭） | 超界 400 |
| 私钥能被 SSH 库解析（含 passphrase 解密） | 解析失败 400 `field=ssh_private_key` |
| 全局开关关闭 | 400 `field=ssh_tunnel`（写入即拒，见 §4.7） |

### 4.5 存储（新迁移 `021_ssh_tunnel.sql`，additive）

```sql
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS ssh_tunnel JSONB;
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS ssh_secret_enc TEXT;
ALTER TABLE datasources ADD COLUMN IF NOT EXISTS ssh_key_version INT;
ALTER TABLE datasources ADD CONSTRAINT datasources_ssh_secret_needs_tunnel
  CHECK (ssh_secret_enc IS NULL OR ssh_tunnel IS NOT NULL) NOT VALID;
```

- `ssh_tunnel` 只存非密字段（host/port/user/auth/host_key_sha256/timeouts）。
- `ssh_secret_enc` 存 AES-256-GCM 密文（base64，含 nonce，沿用 `crypto.rs` 的封装格式）。
- `NOT VALID` 让存量行不受影响；代码侧同样校验。不加唯一约束（多源可共用同一跳板机）。

### 4.6 加密作用域（`§9.2` additive，不改既有语义）

现 AAD 恒为 `datasource_id`（`crypto.rs:205/267`），意味着「DB 口令密文」与「SSH 密钥密文」**可互换**：
攻击者拿到库写权限后把前者塞进 `ssh_secret_enc`，解密会成功但用途错位。

- 新增 `encrypt_scoped(scope, datasource_id, plaintext)` / `decrypt_scoped(scope, ...)`：
  AAD = `format!("{datasource_id}#{scope}")`，`scope` ∈ {`db-credential`,`ssh-secret`}。
- 既有 `encrypt` / `decrypt` 签名与 AAD **保持不变**（存量密文可解）；内部改为调用
  `*_scoped("db-credential", ...)` 会是破坏性变更 ⇒ v1 让两套并存，只在 SSH 路径用 scope 版。
- 反向用例：用 `db-credential` 作用域加密的密文，用 `ssh-secret` 作用域解密必须失败。

### 4.7 指纹与开关（`§9.5.1` additive）

`fingerprint()` 追加两项，使「改隧道 ⇒ 重建」自然成立：

```text
"ssh_tunnel": 规范化 JSON（键排序、缺省值补齐）
"ssh_secret_digest": sha256(ssh_secret_enc) 的十六进制；无密钥时为 null
```

- 用密文摘要而非明文：AEAD 每次加密 nonce 随机，重新保存同一口令也会变指纹 ⇒ 重建一次，语义正确（凭据可能已轮换）。
- 全局开关 `PLATFORM_SSH_TUNNEL_ENABLED`（默认 **false**，与 `privileged_write_enabled` 同风格）：
  - 关闭时**写入拒绝**（400），避免「存了配置却用不上」；
  - 关闭时若库中已有带隧道的源（开关被关掉的历史数据）⇒ 建池**失败**并报
    `config_error: ssh tunnel disabled by server configuration`，**禁止静默回落到直连**。

### 4.8 错误语义

| 场景 | 复用 §45 现有码 | 说明 |
|---|---|---|
| 配置非法 / 开关关闭 | `invalid_argument`（400）/ `config_error`（500，建池期） | 不新增业务码 |
| 跳板机不可达 / TCP 超时 / 握手失败 / 认证失败 / 指纹不符 / 会话中断 | **`ssh_tunnel_unreachable`（502，`retryable=true`，`details.datasource_id`）** | §46.6 新增业务码，已随契约冻结（§45 词表 19 → 20）；健康 error 文本带 `ssh_tunnel:` 前缀 |
| 隧道已 Up、目标库自身拒绝连接 | `database_error`（500，`db_type` 有值） | **不得**把隧道层失败落成此码，否则前端无法区分两层故障 |

### 4.9 兼容性

| 维度 | 影响 |
|---|---|
| 旧客户端 | 不传新字段 ⇒ 行为不变；未知字段本就被忽略 |
| 旧数据 | 三列全 NULL ⇒ 直连路径 |
| 旧二进制 + 新库 | 列是新增的，旧查询显式列举 ⇒ 不受影响；回滚安全 |
| 前端旧版本 | DTO 新字段向后兼容（`ssh_tunnel: null` / `has_ssh_secret: false`） |
| MCP 数据面 | 工具名/入参/出参零变化 |

## 5. 技术方案

### 5.1 选型（**S0 已定稿**：russh，见 `docs/spike-ssh-tunnel.md`）

| 方案 | 优 | 劣 | 结论 |
|---|---|---|---|
| **A. `russh`（纯 Rust，tokio）** | 无 C 依赖、无系统包；异常可精确映射到 `PlatformError`；同进程可测；S0 实测 6 条功能项全通、audit 无新增 | 依赖树 +106 normal（含 `rsa`/`ssh-key`/`pkcs1` 三个 RC）；`Channel` 不实现 AsyncRead（需 `into_stream`） | **已采用（0.65.1，`default-features=false` + `ring`,`rsa`）** |
| B. `ssh2`（libssh2 绑定） | 成熟 | 需 C 工具链 + 可能需 openssl，镜像体积与供应链都变重；阻塞式 API 需包线程 | 备选 |
| C. 子进程 `ssh -L` | 零新依赖、行为最接近运维手工操作 | 依赖运行时镜像含 openssh-client；主机密钥/退出码/僵尸进程都要自己管；单测难 | 备选（若 A 的审计不过） |
| D. 只在文档里要求运维自建隧道（`ssh -L` 由外部托管） | 零开发 | 无租户归属、无审计、无健康、重启即断 | 不采纳（但这仍是 v1 的降级运行方式） |

### 5.2 依赖与构建

- `backend/Cargo.toml` [workspace.dependencies] 增加 `russh`，**固定小版本**（如 `0.65`），
  `default-features = false` 按需开客户端所需特性（具体组合由 S0 实测确定，不在此臆断）。
- `platform-datasource/Cargo.toml` 引用 workspace 依赖；`ssh-key` 若需单独解析私钥，同样走 workspace 固定版本。
- S0 产出（已完成，见 `docs/spike-ssh-tunnel.md`）：依赖 +107 全量 / +106 normal、`cargo audit` exit 0、
  无新增 `-sys` 依赖、`rust:1.94-slim` 内可编译、6 条功能项（含错指纹拒绝）实测通过。
- **版本固定**：`russh = "=0.65.1"`，不让小版本漂移；升级必须重跑 spike §3 的 6 条 + `cargo audit`。

### 5.3 运行时结构

```text
              管理面 PUT /datasources/{id}
                        │ ssh_tunnel JSONB + ssh_secret_enc
                        ▼
        reconcile(30s) ── spec_from_record ──▶ DataSourceSpec{ ssh_tunnel }
                        │
                        ▼
            SshTunnel::open(cfg, db_host, db_port)
                        │  ① TCP → bastion:22  ② KEX + host-key 校验
                        │  ③ 认证              ④ listen 127.0.0.1:0
                        ▼
        ┌────────────── SshTunnel (Arc) ──────────────┐
        │  listener ──accept──▶ 每个连接一个 channel    │
        │            direct-tcpip db_host:db_port      │
        └───────────────┬──────────────────────────────┘
                        │ 127.0.0.1:<ephemeral>
        ┌───────────────┴───────────────┐
        ▼                               ▼
   PgPool(read)                   PgPool(write, §20.2)
        │                               │
        └────────── 密文传输于 SSH 通道 ─┘
                        ▼
                  bastion sshd ──▶ pg.internal:5432
```

### 5.4 模块与职责

新增 `backend/crates/platform-datasource/src/tunnel.rs`：

| 类型 | 职责 |
|---|---|
| `SshTunnelConfig` | 非密配置 + 作用域凭据；`validate()`；`Debug` 手写（不打印 user/secret） |
| `SshTunnel` | 持有 listener 与 supervisor task；`local_addr()`、`state()`、`shutdown()` |
| `TunnelState` | `Connecting / Up / Down{reason}`，供健康与指标读取 |
| `accept_loop` | 每 accept ⇒ 取当前 session ⇒ `channel_open_direct_tcpip` ⇒ `copy_bidirectional` |
| `supervise` | session 断开后按 1s→2s→5s→10s（**封顶 10s，不累加到「睡死」**，符合 §14.1 #16 精神）重连，累计失败 `N=10` 次后置 `Down`（供健康与告警），但**继续按 10s 间隔重试**——跳板机恢复后无需重启进程即可自愈（S2 实测） |

关键约束：

- **本地端口只绑一次**，重连复用同一端口（listener 不重建），避免池里已连接的地址失效；
  session 断开期间新 accept 立即关闭（客户端得到 EOF，sqlx 触发重连）。
- 并发 channel 上限 = `pool.max_connections * 2 + 4`（读写两池 + 余量）；超限直接关闭。
- 不做远端执行、不做 `tcpip-forward`；收到服务端 `forwarded-tcpip` / 转发请求一律拒绝并计数。

### 5.5 与既有装配的接线

| 位置 | 改动 |
|---|---|
| `registry.rs:198` `register_from_spec_with_fingerprint` | 解析→建隧道→把 `Arc<SshTunnel>` 传给两次 `build_adapter`（write 先、read 后），并存入 `DataSourceHandle` |
| `registry.rs:251` `build_adapter` | 新增参数 `tunnel: Option<&Arc<SshTunnel>>`；为 `Some` 时把 `host:port` 换成 `tunnel.local_addr()`，URL 其余不变 |
| `registry.rs:150` `health_check` | 隧道 `Down` 时不打 DB，直接返回 `unhealthy(error="ssh_tunnel: ...")`，省一次超时 |
| `spec.rs:26` | 新增 `ssh_tunnel: Option<SshTunnelConfig>`（`SecretString` 字段不参与 `Debug`） |
| `spec.rs:137` `fingerprint` | 追加 §4.7 两项 |
| `platform-admin/src/spec.rs` `spec_from_record` | 解析 `ssh_tunnel`，解密 `ssh_secret_enc`（用 scope 版） |
| `platform-admin/src/handlers/datasource.rs` | `build_record`/更新分支写入新列；`test`/`test_unsaved` 走同一路径；`change_snapshot` 排除密钥 |
| `platform-server/src/main.rs` | 读取 `PLATFORM_SSH_TUNNEL_ENABLED` 注入 `AdminState` / reconcile；进程退出时 `shutdown` 全部隧道 |

### 5.6 超时与资源预算

| 项 | 值 | 理由 |
|---|---|---|
| `connect_timeout_secs` | 默认 10，上限 10 | 必须小于建池 30s（`reconcile.rs:24`），给鉴权与 DB 握手留余量 |
| 单连接 channel | ≤ 32 KiB 双向缓冲 | 与 `copy_bidirectional` 默认策略一致 |
| 隧道数 | ≤ 数据源数（每源 1 条） | 不做跨源复用（N4） |
| 重连间隔 | 1/2/5/10s，封顶 10s，上限 10 次 | 固定上限 + 超时退出（§14.1 #16） |

### 5.7 TLS / SNI（必须写进已知限制）

现 `network_url` 不带 `sslmode` / `sslrootcert`，PG 走 sqlx 默认（prefer，不校验证书）。
隧道后目标地址变成 `127.0.0.1`，若未来开启「校验服务端证书」会因 SNI/主机名不匹配失败。

- v1：**不改变现有 TLS 行为**，在 `progress.md §7` 明确记录「隧道模式下无法做证书主机名校验」。
- v2 预留 `ssh_tunnel.tls_server_name`（覆盖 SNI 与校验名），需契约增量（§13 Q5）。

### 5.8 失败模式与表现

| 失败 | 表象 | 处理 |
|---|---|---|
| 跳板机不可达 / 端口封 | 建池失败，健康 `ssh_tunnel: connect timed out` | 30s 对账重试；指标 +1 |
| 主机密钥不符 | 建池失败，`ssh_tunnel: host key mismatch` | 不重试同一指纹，避免重试风暴 |
| 认证失败 | 建池失败，`ssh_tunnel: authentication failed` | 同上；凭据错误属配置问题 |
| 目标库拒绝（跳板到库不通） | 隧道 Up，DB 报连接错 | 健康 error 无 `ssh_tunnel:` 前缀 ⇒ 可区分 |
| 会话中途断 | 现存连接 EOF；supervisor 重连 | 期间查询报错，恢复后自动可用 |
| 目标库慢 | 隧道不设空闲超时，交给 DB 侧 | 避免长事务被隧道掐断 |

## 6. 安全设计

### 6.1 威胁 → 控制

| 威胁 | 控制 | 验证 |
|---|---|---|
| 密钥明文落盘 | AES-256-GCM（`crypto.rs`），密钥来自 `PLATFORM_MASTER_KEY` | 单测：密文 ≠ 明文；换钥失败 |
| 密文换位（DB 口令当 SSH 密钥） | AAD 作用域 `{id}#ssh-secret` | 反向用例 §4.6 |
| MITM / 伪造跳板机 | 必须固定 `host_key_sha256`；不匹配立即失败；默认**不提供**「首次信任」 | 容器用例错指纹 |
| 不安全模式被滥用 | 仅 `PLATFORM_ALLOW_INSECURE_SSH_HOST_KEY=true`（默认 false，与 `allow_inline_credentials` 同风格）才允许省略指纹；打开时每次建池 `warn!` + 指标 | 单测 + 审计快照标记 |
| 跳板机沦为内网扫描器 | 出站只允许配置的 `host:port`；拒绝 `tcpip-forward`/`forwarded-tcpip`/exec/subsystem | AC-4 |
| 越权配置跳板机 | `datasource:write` 权限 + 每次 create/update 写 `admin_changes`（actor/tenant/before/after） | AC-10 |
| 资源耗尽 | 并发 channel 上限、握手超时、重连封顶、单源 1 隧道 | 单测/压测（可选） |
| 日志泄露密钥 | tracing 字段白名单；`SshTunnelConfig` 手写 `Debug`；错误文本不复述输入 | 单测：`format!("{:?}", cfg)` 不含密钥 |
| 私钥被写进审计 | `change_snapshot` 只记 `ssh_auth` / `ssh_host` / `has_ssh_secret` | AC-10 断言 |

### 6.2 密钥处理细则

- 私钥/口令只在内存中短暂存在（`SecretString` / `Zeroizing<String>`），用完即丢。
- 不支持「私钥文件路径」（避免网关读本地任意文件）；也暂不支持 env/vault/k8s 引用 —— 这两条留 §13 Q1。
- 轮换：`platform-cli credential reencrypt`（§9.5）**必须覆盖**新列，否则主密钥轮换后旧 SSH 密文不可解。这是 S1 的硬性验收项。

## 7. 可观测性与运维

| 类型 | 名称 | 说明 |
|---|---|---|
| gauge | `platform_ssh_tunnel_state{datasource}` | 0=down 1=up（-1=未启用/已移除，与 `platform_datasource_key_version` 风格一致） |
| counter | `platform_ssh_tunnel_reconnects_total{datasource,outcome}` | outcome ∈ `reconnected/failed` |
| histogram | `platform_ssh_tunnel_handshake_seconds{datasource}` | 观测跳板机抖动 |
| log | `data source ssh tunnel opened/closed/reconnect failed` | 字段：id、ssh_host、port、reason；**不含** user / 密钥 / 指纹全值 |
| health | `HealthReport.error` 前缀 `ssh_tunnel:` | 区分隧道层与 DB 层 |
| 审计 | `datasource.create/update` 快照 | `ssh_auth`、`ssh_host`、`ssh_port`、`has_ssh_secret` |

运维手册（`docs/release-runbook.md` 后续补一节）：开启开关前置条件、跳板机账号最小权限（只允许 `direct-tcpip`）、
出口 DNS 要求（`host` 由跳板机解析）、排障顺序（指标 → 健康 error → 手工 `ssh -v` 对照）。

## 8. 兼容与迁移

1. **迁移** `021_ssh_tunnel.sql`：三列 + 一条 `NOT VALID` CHECK；存量行不受影响；在真 PG16 上跑 `platform-storage` 迁移用例。
2. **回滚**：代码回滚到旧版即可（旧版不读新列）；如需清列，单独提供 `down` 脚本但**不在发布流程自动执行**。
3. **主密钥轮换**：`reencrypt` 覆盖 `ssh_secret_enc`；未覆盖时轮换后该源建池失败（明确报错，不静默直连）。
4. **副本/主备**：隧道是进程内状态；`role=data` 的副本各自建自己的隧道（与 `reconcile` 每副本运行一致，`§34.2`）。
   不引入分布式锁 —— 多副本各一条隧道会占用跳板机连接，需在运维手册注明 `MaxSessions` 规划。
5. **文档回写**：`progress.md §7` 新增条目（已实现 / 遗留 / 未验证）；`interfaces.md §46` 冻结记录。

## 9. 测试计划

### 9.1 矩阵

| 层 | 用例 | 命令 |
|---|---|---|
| 配置/校验 | `ssh_tunnel` 解析、边界值、sqlite 拒绝、开关关闭 | `cargo test -p platform-datasource --lib tunnel` |
| 指纹 | 改 tunnel ⇒ 变；改 name ⇒ 不变；密文变化 ⇒ 变 | `cargo test -p platform-datasource --lib fingerprint` |
| 加密 | 作用域隔离、换钥、Base64/格式 | `cargo test -p platform-datasource --test encryption` |
| 管理面 | 创建/更新/测试连接、DTO 脱敏、审计快照 | `cargo test -p platform-admin --test datasource_http`（真 PG16） |
| 存储 | 迁移、upsert/读取新列、级联删除 | `TEST_DATABASE_URL=... cargo test -p platform-storage --test repos -- --test-threads=1` |
| 真机 | 跳板机 + 未发布端口的 PG16；密码/私钥双路径；错指纹；sshd 重启自愈 | `cargo test -p platform-datasource --test ssh_tunnel_containers -- --ignored` |
| 前端 | 表单条件渲染、保存回读、i18n 中英 | `corepack pnpm --dir frontend verify` + `e2e/24-ssh-tunnel.spec.ts` |
| 门禁 | fmt / clippy / check | 见 §12 |

### 9.2 真机容器方案（`tests/ssh_tunnel_containers.rs`）

```text
[postgres:16-alpine]  ← 不发布端口，仅在容器网络内可达
        ▲
        │ pg.internal:5432
[linuxserver/openssh-server]  ← 宿主映射 2222；挂载测试生成的 authorized_keys / 密码
        ▲
        │ 127.0.0.1:2222
   SshTunnel ──▶ PgPool
```

- sshd 侧必须把 `AllowTcpForwarding` 设为 `local`（镜像默认是 `no`，S0 实测会直接拒转发，见 `docs/spike-ssh-tunnel.md §3.2`）。
- 与既有容器用例一致：`#[ignore = "requires Docker (testcontainers)"]`；**PG 不映射端口**（避免与 5432 白名单冲突，
  `progress.md §7 #18` 的坑），sshd 用独立端口 2222。
- 测试内生成 ed25519 密钥对（`ssh-key` crate）写入 sshd 容器，避免把任何密钥提交进仓库。
- 断言顺序：① 直连 `127.0.0.1:`（无端口）失败 → ② 建隧道后 `list_tables` 成功 → ③ 换错指纹失败 →
  ④ 重启 sshd 后 ≤10s 恢复 → ⑤ 私钥路径同样成功。

### 9.3 反向用例（规则强制，「去掉改动就变红」）

| 改动 | 应失败的用例 |
|---|---|
| `build_adapter` 里跳过隧道分支（直接用原 `host:port`） | 真机 AC-2（`list_tables` 变红） |
| `fingerprint` 不纳入 `ssh_tunnel` | 单测「改 tunnel ⇒ 指纹变」（变红） |
| `decrypt_scoped` 忽略 scope | 换位用例（变红） |
| 去掉主机密钥校验 | AC-3（错指纹用例变红） |
| 隧道失败映射回 `database_error` | 业务码分类用例变红（§46.6） |
| 开关关闭时回落直连 | AC-7（变红） |
| `change_snapshot` 里加入 `ssh_auth` 之外的密钥字段 | AC-10（变红） |

### 9.4 未验证项（PR body 必须写清）

前端 e2e 需完整栈（PG16 + server + 前端），本地若无法起栈则列「未验证」；跨副本与真实跳板机 `MaxSessions` 压测不在本批。

## 10. 风险与缓解

| # | 风险 | 影响 | 缓解 |
|---|---|---|---|
| R1 | `russh` 依赖树新增 advisory，触发 `cargo audit` 阻断 | 无法合并 | S0 先测；不行则退 B/C 方案（§5.1） |
| R2 | 隧道抖动导致池进入坏状态 | 查询失败 | supervisor 固定端口重连 + 健康标记 + 30s 对账兜底 |
| R3 | 跳板机连接数被打满（多副本 × 多源） | 新源起不来 | 运维手册给 `MaxSessions/MaxStartups` 建议；后续可加全局隧道上限（§13 Q2） |
| R4 | TLS 主机名无法校验（§5.7） | 中继层仍可靠（SSH 已加密+认证） | 文档明确；v2 加 `tls_server_name` |
| R5 | 管理员误配跳板机成为内网跳板 | 横向移动 | 权限 + 审计 + 只允许单目标 `direct-tcpip` + 出口白名单（第二阶段） |
| R6 | 云 CI 停用期本地无完整验证 | 质量风险 | 按 `ci-local-verification.md` 跑矩阵；真机用例必须真跑并贴输出 |
| R7 | 主密钥轮换漏掉新列 | 轮换后源全挂 | `reencrypt` 覆盖 + 专门用例（S1 验收） |
| R8 | `russh` 链上 3 个 release candidate（`rsa 0.10-rc` / `ssh-key 0.7-rc` / `pkcs1 0.8-rc`） | RC 的 API 在小版本内可变，升级易破 | 精确固定版本；每次升级重跑 S0 §3 六条 + audit；S2 评估能否去掉 `rsa` feature（只留 ed25519/ECDSA） |

## 11. 分期、并行度、文件范围

### 11.1 并行度评估（CODEBUDDY.md §6 / §14.4）

```text
[并行度] 分波并行(S1 → S2 → [S3 ∥ S6-前端] → S5)
[判据] 文件交集：S3 与 FE 不相交（backend/** vs frontend/**）；契约：未冻结（S1 先冻结 §46）；
       前置：已核实「无 SSH 实现」；依赖：S3←S2←S1，S5←S2/S3
[资源] 轻-中等权重为主；S5 真机用例属重型，独占（同时最多 1 个）
[否决项] 未命中（≈2.3k 行 / 18 文件 / keystone 为 tunnel.rs + registry 接线）
```

> 说明：S1 与 S3 都碰 `dto.rs` / `spec.rs` / `registry.rs`，**必须串行**；只有前端（`frontend/**` + `locales/*.ts`）
> 可在契约冻结后与 S3 并行。`locales/*.ts` 属共享文件，串行改或 3-way 合并（§6.3）。

### 11.2 切片

| 片 | 内容 | 产出（首个可见物） | 依赖 |
|---|---|---|---|
| **S0** | Spike：`russh` 在 `rust:1.94-slim` 内编译 + 最小隧道跑通 + `cargo audit` / 体积测量 | `docs/` 下新增的 spike 结论文档（版本钉死 + 依赖增量，S0 交付物） | — |
| **S1** | 迁移 021 + 存储读写 + 加解密作用域 + `reencrypt` 覆盖 + `PlatformError::SshTunnelUnreachable` 与 502 映射 + `ErrorCode` 新枚举项（§45 词表 19 → 20） | 存储层 + `platform-core` 用例绿 | S0（契约 §46 已冻结） |

> 进度：**S0–S6 全部完成**（`progress.md §7 #121`–`#127`）。功能已具备端到端能力（契约 / 存储 / 内核 / 接线 / 管理面 / 真机 / 前端）。S1 的 `ssh_secret_enc` 存 `CredentialRef::Encrypted` 的 JSON 序列化（ciphertext + nonce + key_version），与 `credential_ref` 同构；`ssh_key_version` 冗余列供按版本扫描。
| **S2** | `tunnel.rs`：配置校验、握手、host-key pin、accept/supervise、指标 | 单测 + 一个「本地 sshd 容器」最小用例 | S1 |
| **S3** | 接线：`spec`/`fingerprint`/`build_adapter`/`handle`/health/reconcile/开关 | 真机 AC-2 绿 | S2 |
| **S4** | 管理面：DTO、校验、`test`/`test_unsaved`、审计脱敏 | `datasource_http` 全绿 | S3 |
| **S5** | 真机矩阵收口：错指纹 / 重启自愈 / 反向用例 / 全量本地 CI | 真机用例全绿 + PR body 证据 | S3,S4 |
| **S6** | 前端：表单分区、类型、i18n、e2e；文档回写（`progress §7`、runbook） | `pnpm verify` 绿 + e2e spec | 契约冻结 |

### 11.3 估算与文件范围

| 区块 | 文件 | 估算 |
|---|---|---|
| 核心 | `platform-datasource/src/tunnel.rs`（新，≈700 行含测试） | 700 |
| 接线 | `spec.rs`、`registry.rs`、`lib.rs`、`crypto.rs` | 220 |
| 存储 | `migrations/021_ssh_tunnel.sql`、`src/datasource.rs` | 120 |
| 管理面 | `dto.rs`、`handlers/datasource.rs`、`spec.rs`、`state.rs` | 260 |
| 服务端 | `main.rs`、`reconcile.rs`、`metrics.rs` | 90 |
| CLI | `platform-cli`（reencrypt 覆盖） | 60 |
| 前端 | `DataSourceForm/index.vue`、`types/datasource.ts`、`locales/{zh-CN,en-US}.ts`、1 个 e2e | 320 |
| 测试 | `tests/ssh_tunnel_containers.rs`（新）、`datasource_http.rs`、`repos.rs`、`encryption.rs` | 450 |
| 依赖 | `Cargo.toml`（workspace + crate）、`Cargo.lock` | 10 |

合计 ≈ **2.2k 行 / 18 文件**（含测试）。

## 12. 完成定义（DoD）

1. `interfaces.md §46` 已冻结（2026-11-10，PR #312），实现与契约逐条对齐；新业务码 `ssh_tunnel_unreachable` 已在 `PlatformError` / `ErrorCode` 落地；
2. 迁移 021 在真 PG16 通过，确认**未静默 skip**；
3. 真机用例（AC-1/2/3/9）实跑通过，贴真实输出；
4. 六条反向用例逐条「去掉改动即变红」并有前后截图/输出；
5. `cargo fmt --all --check` / `clippy --workspace --all-targets -- -D warnings` / `check --workspace --all-targets` / `cargo test --workspace` 全绿；
6. `corepack pnpm --dir frontend verify` 全绿；受影响 e2e 通过或明确列「未验证」；
7. `docs/progress.md §7` 新增条目（已实现 / 遗留：TLS 主机名、多跳、agent 认证 / 未验证项）；
8. 单 PR 一主题：本功能拆 **≥3 个 PR**（S1 契约+存储 / S2+S3 核心 / S4+S6 管理面与前端），不打包。

## 13. 开放问题（需评审决策）

| # | 问题 | 备选 | 建议 |
|---|---|---|---|
| Q1 | SSH 凭据是否也支持 `env`/`vault`/`k8s` 引用 | 只支持加密列 / 复用 `CredentialRef` | **已决（2026-11-10）：v1 不做**，只走加密列；已记入 §46.9 与 `progress §7 #119` |
| Q2 | 是否需要全局隧道上限 / 每跳板机连接上限 | 无 / 全局 N 条 | v1 无，靠运维手册；有压测数据再定 |
| Q3 | 多跳（ProxyJump） | v1 不做 | 保持不做，避免隧道套隧道 |
| Q4 | 是否为隧道失败新增 §45 业务码 | 复用 `database_error` / 新增 | **已决（2026-11-10）：新增** `ssh_tunnel_unreachable`（502 / `retryable=true` / `details.datasource_id`），随 §46 冻结，词表 19 → 20 |
| Q5 | 是否引入 `tls_server_name` 以恢复证书主机名校验 | v1 不做 | 作为隧道模式的后续增强，单独 PR |
| Q6 | 是否允许「首次信任」主机密钥（TOFU） | 否 / 开关控制 | v1 否；只留不安全开关，且默认关 |
| Q7 | 私钥 passphrase 存哪 | 第二列 / 信封内嵌 / 不支持 | **已决（S4）**：写入时解析并规范化为**无加密 PEM** 再整体加密存储（`normalize_private_key`），passphrase 不落库、不加列 |

## 13.1 决策记录

| 日期 | 决策 | 依据 |
|---|---|---|
| 2026-11-10 | 契约 `§46` + 新业务码 `ssh_tunnel_unreachable` 冻结（PR #312） | 契约先行（CODEBUDDY.md §2） |
| 2026-11-10 | Q1：SSH 凭据 v1 不做 `env`/`vault`/`k8s` 引用 | 与 DB 口令现状一致，避免本轮引入第二个凭据解析面；缺口写入 §46.9 |
| 2026-11-10 | Q4：新增隧道专用业务码而非复用 `database_error` | 前端 / Skill 需区分「跳板机不通」与「数据库不通」，复用会让两层故障不可辨 |
| 2026-11-10 | S0 定稿：采用 `russh 0.65.1`（`ring`+`rsa`，精确固定版本） | S0 spike 6 条功能项全通、audit 无新增；备选 `ssh2` 引入 C 依赖、子进程方案无法精确映射错误码（`docs/spike-ssh-tunnel.md`） |
| 2026-11-10 | 跳板机最小权限 = `AllowTcpForwarding local` + `PermitOpen <db>:<port>`，**不是** `no` | `AllowTcpForwarding no`（镜像默认）会让 `direct-tcpip` 直接被拒，且两侧都不提示配置原因 |

## 附录 A：契约正文

契约已冻结在 `docs/interfaces.md §46`（46.1 形状与语义 / 46.2 校验 / 46.3 存储 / 46.4 加密作用域 /
46.5 指纹 / 46.6 错误·业务码·开关 / 46.7 兼容性 / 46.8 验收与反向用例 / 46.9 本版不做）。
本计划书不再复制契约正文，避免两处版本漂移。