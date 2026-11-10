# S0 Spike：SSH 隧道客户端选型（russh 0.65）

> 日期 2026-11-10 · 状态：**已完成**，结论用于 `docs/ssh-tunnel-plan.md` §5.1 / §10
> 关联契约：`docs/interfaces.md §46`（已冻结）· 计划书：`docs/ssh-tunnel-plan.md`（S0 切片）

## 1. 结论

**采用 `russh 0.65.1`（`default-features = false`，features = `ring`, `rsa`）**，三条前提：

1. 接受 **+75 个新 crate**（其中 `rsa`、`ssh-key`、`pkcs1` 是 **release candidate**，见 §4.2）；
2. 跳板机必须开 **`AllowTcpForwarding local`**（默认 `no` 会拒绝一切转发，见 §3.1）；
3. `cargo audit` 在加入前后**均 exit 0**，无新增 advisory（但 advisory 库实时拉取，需按 §5 持续复核）。

不采用备选的理由不变：`ssh2` 引入 libssh2 C 依赖与交叉编译负担；子进程 `ssh -L` 无法把失败精确映射成 `ssh_tunnel_unreachable`，且进程/退出码/僵尸进程要自己管。

## 2. 验证环境

| 项 | 值 |
|---|---|
| 客户端镜像 | `rust:1.94-slim@sha256:cf09adf8…`（与 `deploy/Dockerfile.allinone` 同一 digest） |
| 客户端版本 | rustc 1.94.1 / russh 0.65.1 / tokio 1.x |
| 跳板机 | `linuxserver/openssh-server:latest`（容器 `spike-sshd`，宿主 2222） |
| 目标库 | `postgres:16`（容器 `dataai-pg`，5432） |
| spike 工程 | `/workspace/.ci-cache/spike-russh`（gitignored，≈150 行） |

## 3. 实测结果

### 3.1 功能矩阵

| # | 检查 | 结果 |
|---|---|---|
| 1 | 在 1.94-slim 内编译（ring 后端 + rsa） | **通过**，首次全量 dev 构建 15s |
| 2 | 密码认证 | **通过**（sshd 日志 `Accepted password for spike`） |
| 3 | 主机密钥 pin：指纹匹配 | **通过**，与容器内 `ssh_host_ed25519_key.pub` 的 SHA256 一致 |
| 4 | 主机密钥 pin：指纹不匹配 | **拒绝**，`Error: ssh connect / Caused by: Unknown server key`，exit 1 |
| 5 | `direct-tcpip` 到 PG:5432 + 协议往返 | **通过**，Postgres `SSLRequest` 返回 `'N'` |
| 6 | 本地监听 + `copy_bidirectional` 转发同样往返 | **通过**（`127.0.0.1:37853` → `N`） |

第 5/6 条是关键：**字节流真的到了 PG 并拿回了 PG 的应答**，不是「连上就算通」。

### 3.2 运维事实（必须写进 runbook）

1. **默认配置会直接拒绝**：`linuxserver/openssh-server` 的 `sshd_config` 里 `AllowTcpForwarding no`，
   表现是客户端 `channel_open_direct_tcpip` 失败、sshd 日志 `refused local port forward`。
   最小权限写法是 `AllowTcpForwarding local` + `PermitOpen <db-host>:<db-port>`（只放行本地转发、只放行目标库）。
2. 拒绝转发时**不会**在任何一侧提示「配置问题」，客户端只看到握手后的通道错误 ⇒ 必须由网关映射为
   `ssh_tunnel_unreachable` 并把 sshd 侧原因写进运维手册，否则排障会误判成网络不通。

### 3.3 API 事实（S2 施工直接可用）

| 事实 | 说明 |
|---|---|
| `check_server_key` 收到的不是 `PublicKey` | 签名是 `&russh::keys::PublicKeyOrCertificate`，枚举分 `PublicKey { key, hash_alg }` 与 `Certificate(_)`；v1 对证书分支直接返回 `false` |
| `Channel` **不实现** `AsyncRead/AsyncWrite` | 必须 `channel.into_stream()` 得到 `ChannelStream` 才能 `copy_bidirectional`；直接对 `Channel` 调 `read/write` 编译不过 |
| `channel_open_direct_tcpip` 端口是 `u32` | `(target_host, target_port as u32, origin_host, origin_port)`；origin 用 `"127.0.0.1", 0` |
| 指纹算法 | `key.fingerprint(HashAlg::Sha256).to_string()` → `SHA256:<base64 无填充>`，与 `ssh-keygen -lf` 输出一致 |
| 服务端拒绝转发 | `channel_open_direct_tcpip` 返回 `Err`（不是挂起） |

> 注：网上可见的 russh 0.4x 示例（`Handler::check_server_key(&ssh_key::PublicKey)`、直接对 `Channel` 读写）
> 在 0.65 上**全部编译不过**——S2 不要照抄旧示例。

## 4. 成本与风险

### 4.1 依赖增量（在 `platform-datasource` 上临时引入后测得）

| 指标 | 引入前 | 引入后 | 增量 |
|---|---:|---:|---:|
| `cargo tree` 全量包数 | 626 | 733 | **+107** |
| 其中 normal 依赖 | 557 | 663 | **+106** |
| Cargo 报告的新增包 | — | 75 | `windows*` 5 个仅 Windows 目标生效 |

- **无新增 `-sys` / C 依赖**：`ring`、`aws-lc-sys`、`rsa 0.9` 本就在树内，镜像构建不需要新的 `apt` 包，
  发布镜像体积增量预计仅来自二进制本身。
- release 构建（独立 spike：tokio + russh + anyhow）**15.74s**，产物 **4.5 MB**；
  接线到 `platform-server` 后的真实增量尚未测量（见 §6）。

### 4.2 供应链：3 个 release candidate

| crate | 版本 | 来源 |
|---|---|---|
| `rsa` | `0.10.0-rc.18`（同树另有 `0.9.10` 供 jsonwebtoken） | russh 的 `rsa` feature |
| `ssh-key` | `0.7.0-rc.11` | russh 直接依赖 |
| `pkcs1` | `0.8.0-rc.4` | `rsa` 链 |

影响：同时存在两套 `rsa`（0.9 / 0.10-rc），攻击面与维护复杂度上升；RC 版本 API 可能在小版本内变动。
缓解：

1. `Cargo.toml` **精确固定** `russh = "=0.65.1"`（或 `~0.65`），不让自动小版本漂移；
2. 每次升级 `russh` 必须重跑 `cargo audit` + S5 真机用例；
3. 若最后只用到 ed25519 / ECDSA 密钥，S2 可评估去掉 `rsa` feature（减少 `rsa`/`pkcs1` 两个 RC），
   但会失去 RSA 主机密钥兼容 —— 由安全评审定。

### 4.3 其余风险

| 风险 | 观测 | 缓解 |
|---|---|---|
| 依赖体量大（+106 normal） | 编译时间、审计面 | 已论证无 C 依赖；固定版本；S2 只暴露最小 API |
| 隧道断开后池内连接僵死 | 未在 S0 覆盖（S5 的 kill/start 用例） | supervisor 固定端口重连（计划书 §5.4） |
| 证书型主机密钥 | S0 直接拒绝 | v1 明确不支持，写进 §46.9 的「本版不做」 |

## 5. 复核条件

- `cargo audit` 每次 security 步骤都重新拉 advisory 库；出现与 `russh`/`ssh-key`/`rsa` 相关的新条目立即回到本文件评估。
- `russh` 发布 0.66+ 时：优先跟随以摆脱 RC 依赖，并重跑本文件 §3 的 6 条。

## 6. 未验证（S0 边界）

| 项 | 交给 |
|---|---|
| 接线到 `platform-server` 后的 release 二进制 / 镜像体积增量 | S3 / S5 |
| 多并发 channel（池 `max_connections` 级别）下的吞吐与句柄占用 | S5 |
| 真实 `sqlx` 经隧道建池、断线重连 | S5 真机用例 |
| Windows / Pageant / agent 认证 | 非目标（§46.9） |

## 7. 复现步骤

```bash
# 1) 跳板机 + 目标库
docker run -d --name spike-sshd -e PUID=1000 -e PGID=1000 -e USER_NAME=spike \
  -e USER_PASSWORD=spikepass -e PASSWORD_ACCESS=true -p 2222:2222 linuxserver/openssh-server:latest
docker exec spike-sshd sed -i 's/^AllowTcpForwarding no/AllowTcpForwarding local/' /config/sshd/sshd_config
docker restart spike-sshd
# 2) 指纹（容器内公钥 → SHA256 base64）
docker exec spike-sshd cat /config/ssh_host_keys/ssh_host_ed25519_key.pub
# 3) spike 程序（见 .ci-cache/spike-russh）
MODE=probe ./target/debug/spike-russh host.docker.internal 2222 spike spikepass <PIN> <PG_IP> 5432
# 期望：server host key fingerprint / auth ok / pg ssl reply: 1 bytes -> 'N'
```
