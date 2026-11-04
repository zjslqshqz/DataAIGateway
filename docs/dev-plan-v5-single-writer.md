# DataAIGateway 开发计划 v5（单一写者与运行时状态版本化）

> 制定日期：2026-10-30 · 基线：`main@fd0923d`（含 S 方案 #158）
> 定位：**推翻「按端口拆进程」的旧稿**，改为从**状态所有权**入手：先把「进程内可变状态」变得可替换，再谈部署形态。
> 证据标注：**已验证** = 本批读码核对过（附 `路径:行号`）；**待复核** = 实施前须再核。
>
> **实施状态（2026-11-04 核对）**：P0 / P1 / P2 均已交付并合入 `main`（#160–#164、#185、#187）；**P3 多活未做**（本文即列为非目标，另立 v6）；DoD 第 3 条真集群 `kill -9` **暂缓**（开发环境无可用集群，见 `docs/progress.md` §7 #64）。
> 正文已按实施期的两次修订同步：**§4.1 通知通道未实现**（纯 30s 对账）、**§4.2 作用域按 `interfaces.md §34.2` 拆分**。对外契约以 `interfaces.md §34 / §35` 为准。

---

## 0. 一句话结论

今天的三个故障（MCP 挂了全挂、僵死看不见、重启全断）S 方案已解决前两个。但**真正的地基问题不在进程数量，而在「每个进程都私自持有一份可变状态」**：策略/授权只在写它的那个进程里刷新、限流计数每个副本各算一份、后台任务每个副本都跑。这四条让「多副本」今天就是**错的**——不是慢，是不一致。所以 v5 的第一优先级不是拆服务，而是**确立单一写者 + 状态版本化**。

## 1. 现状核对（已验证）

| # | 事实 | 证据 |
|---|---|---|
| 1 | 工具策略 / 角色授权是进程内快照，**只在启动时和写请求所在进程**刷新；无周期重载、无广播 | `platform-server/src/main.rs:192`、`:203`（启动加载）；`platform-admin/src/handlers/mcp.rs:275`、`handlers/roles.rs:23`（仅本进程 `replace`） |
| 2 | 限流是进程内 `DashMap<String, TokenBucket>` —— N 副本 ⇒ 实际 QPS 上限 ×N | `platform-gateway/src/middleware/rate_limit.rs:1-10` |
| 3 | 后台任务无选主：reconcile / 审计清理 / 事务 reaper / 联邦刷新，每个副本各跑一份 | `main.rs:161`、`:179`、`:231`、`:267` |
| 4 | 会话事务是进程内内存态，扩缩容/重启即丢，且天然要求粘会话 | `main.rs:225`（`with_transactions`） |
| 5 | 全仓 **没有任何** `LISTEN` / `NOTIFY` / `advisory_lock` 使用 | `grep -rn 'LISTEN\|NOTIFY\|advisory' backend/crates --include=*.rs | wc -l` = 0 |
| 6 | S 方案已交付（MCP 受监督重启 + 探针覆盖 3001），#158 `@main@fd0923d` | `main.rs:378`、`deploy/k8s/deployment.yaml` |

**推论**：第 1、2 条在 `replicas > 1` 时是**正确性缺陷**（陈旧策略长期生效、限流被放大 N 倍）；第 3 条是资源浪费与竞态；第 4 条是扩缩容的硬约束。四条都不是「拆进程」能解决的。

## 2. 目标与非目标

**目标**

1. 任何可变状态的**写者唯一**，读侧通过「版本号 + 30s 固定对账」在 **≤30s** 内收敛（原计划的 `LISTEN/NOTIFY` 加速**未实现**，见 §4.1 注）。
2. 后台任务的**全局副作用**全局单实例执行；进程本地循环按 `interfaces.md §34.2` 每副本执行。
3. 数据面（MCP + SQL 执行）可**主备切换**，重启/升级不再必然全断。
4. 对外 REST / MCP 契约**零变更**。
5. 每一步都能单独回滚，且不要求一次性改完部署。

**非目标**

- 不做多活数据面（形态 B）——吞吐不是当前瓶颈，先不背分布式计数与事务外置的复杂度。
- 不引入 Redis / Kafka / NATS：`advisory lock` + `LISTEN/NOTIFY` 足够到中等规模，多一个中间件就多一个故障点。
- 不改 MCP 协议、不改工具集、不改 SQL 守卫。

## 3. 形态选型

| 形态 | 做法 | 结论 |
|---|---|---|
| **A. 单写者主备** | 控制面无状态多副本；数据面 1 active + 1 standby，PG 咨询锁选主 | **采用**。内存态实现全部保留（因为只有一份），零分布式一致性成本 |
| B. 多活无状态化 | 限流共享化、事务外置到 executor 分片、每请求版本校验 | 暂不做。两跳延迟 + 运维面翻倍，吞吐不够时再议 |
| C. 按端口拆进程（旧稿 v5） | MCP 独立角色 + 内部 RPC + 令牌透传 | **作废**，理由见 §9 |

## 4. 架构设计（形态 A）

~~~
控制面 control    N 副本（无状态）      3000  纯 CRUD + 校验；写 DB 后 bump 版本
数据面 data       1 active + 1 standby  3001  MCP + SQL 执行 + 会话事务
后台循环           跟随各副本             —    审计清理=选主单写者；reconcile / reaper / 联邦刷新=每副本
~~~

### 4.1 状态版本化（P0，最优先）

- 新表 `platform_state_version(key text primary key, version bigint not null, updated_at timestamptz)`，迁移 **`016_state_version.sql`**（初稿写 `009`，实施时编号顺延；009 是外部目标唯一名）；
- 写者：与业务写入**同事务** `UPDATE ... SET version = version + 1`；
- 读者：`platform-server/src/state_sync.rs` **每 30s 读一次全表**，仅当版本**严格变大**时 `load_table` + `replace`；写请求所在副本仍即时刷新；
- 覆盖对象（**实施收窄，以 `interfaces.md §34.1` 为准**）：`tool_policies`、`role_grants` 两行；
- **未实现**：`pg_notify` / `PgListener`（`grep -rnE 'pg_notify|LISTEN|PgListener' backend/crates` = 0）。因此没有「典型 <1s」的加速通道，收敛上界仍是 30s；其余状态各自有更直接的机制：`settings` 走 `HotReloadConfig` 的 `arc-swap` 热替换、`column_masks` 每次调用直读（`platform-gateway/src/masking.rs`）、`external_targets` 由联邦 30s 刷新循环覆盖——三者不需要版本行。

> 为什么只有轮询也够：契约 `interfaces.md §34.1` 只承诺「30s 内收敛」，并未要求通知通道。若将来补 `LISTEN/NOTIFY`，上界不变，只影响典型时延。

### 4.2 单一写者（P1）

- 选主：`pg_try_advisory_lock(hashtext('dataaigateway:worker'))`，绑定**专用连接**（非业务池）；连接断开即释放，其它副本下一周期竞争；
- **作用域（2026-11-01 修订，#185；契约 `§34.2`）**：只有**审计保留清理**是全局单写者（重复执行会重复删除/重复导出）；`reconcile` / 会话事务 `reaper` / 联邦刷新维护的是**进程本地状态**，必须每副本执行——挂到锁上会让 standby 永久陈旧；
- 丢锁 → 单写者循环立即停（不再等 tick）；进程本地循环不受影响；
- 关闭开关：`runtime.leadership_enabled=false` ⇒ 全局副作用由所有副本执行（单实例 / 排障用，多副本不安全），**不影响**进程本地循环。

### 4.3 数据面主备（P2）

- `pg_try_advisory_lock(hashtext('dataaigateway:dataplane'))`：拿到锁的进程才 `bind` 3001 并对外 Ready；
- readiness 判据从「依赖健康」升级为「依赖健康 **且** 我是 leader」（`/api/v1/system/check` 增加 `leader` 项，§31 语义扩展，非破坏）；
- standby 只连 DB、预热快照与注册表，不监听 3001；
- 故障转移窗口 ≈ 锁释放（连接断开即释放）+ 探针周期，建议数据面 `periodSeconds: 5`。
- **假死检测（2026-11-04 补，部署层）**：data 的 liveness 改为 leader 感知的 exec 探针（standby 视为健康，leader 须 3001 应答）——进程假死会被重启，锁随之释放。不改变锁语义；节点级失联仍不在覆盖内（`progress.md` §7 #65）。

### 4.4 保留「内存态」的理由

限流桶、策略快照、事务会话继续放进程内 —— 因为形态 A 保证了它们**只有一份**。这是本方案与旧稿最大的区别：**不去分布式化状态，而是让状态只有一个主人。**

## 5. 契约变更（先冻结再动码）

| 位置 | 变更 | 兼容性 |
|---|---|---|
| `interfaces.md` 新增 §34「后台单一写者与运行时状态版本」 | 版本表语义、收敛上界 30s、advisory lock 选主、`platform_background_leader` 指标 | 新增 |
| `interfaces.md` 新增 §35「数据面角色与主备探针」 | role 语义、standby 行为、故障转移时序、`/system/check` 新增 `leader` 项 | 新增取值与新检查项，`status` 取值不变 |

> 编号校正（2026-10-30）：本节曾写「§33 / §34」，但 **§33 已被 M11 D1 仪表盘占用**；新增章节顺延为 **§34 / §35**。
| 对外 REST / MCP | **零变更** | — |

## 6. 配置变更

~~~yaml
runtime:
  role: all                 # all | control | data（缺省 all = 单实例形态）
                            # worker 不是独立角色：后台单写者由咨询锁选主；role=worker 被 validate() 拒绝
  leadership:
    enabled: true           # 单副本部署可关，关掉后本进程恒为 leader
runtime.version_sync:
  poll_interval_secs: 30    # 对账兜底周期，固定不累加
~~~

启动校验（fail-fast）：`role=data` 且 `leadership.enabled=false` 时直接拒绝启动（否则会出现双写者）。

## 7. 部署变更

| 对象 | 改动 |
|---|---|
| `deploy/k8s/`、`deploy/helm/` | P2 起支持 `role=control`（N 副本，Service 3000）与 `role=data`（2 副本，Service 3001，仅 Ready 的 leader 收流量） |
| 探针 | data 角色 readiness 走 `/system/check`（含 leader）；standby 恒 NotReady |
| NetworkPolicy | 控制面 ↔ 数据面仅放行 3000/3001，无需内部令牌（无进程间调用） |
| 迁移 | 仍由 Job 执行；`PLATFORM_SKIP_MIGRATE` 不变 |

> 关键：**形态 A 不需要进程间 RPC**。控制面只写 DB，数据面读 DB + 收 NOTIFY —— 没有身份透传、没有服务令牌，也就没有新的信任边界。

## 8. 分波实施

### P0 状态版本化（不改部署，当天可合）
- 迁移 **016** + `state_sync` 版本比对 + **2 个**跨进程快照接入（`tool_policies` / `role_grants`）；~~NOTIFY 订阅~~ 未实现（见 §4.1）；
- 验收：真 PG16 下「A 进程改策略 → B 进程 30s 内生效」；反向用例 —— 去掉版本比对，该用例必须变红。实际套件：`platform-storage --test state_version`、`platform-server --test state_convergence`。

### P1 后台任务选主
- `LeaderGuard` + **审计保留清理**接入 + 丢锁即停（原计划「四个循环全部接入」已由 §34.2 修订为按作用域拆分）；
- 验收：起两个进程，断言只有一处执行审计清理；同时断言 follower 仍在跑 reconcile；反向用例 —— 把 `try_acquire` 改成恒真 / 把 reconcile 重新挂回锁，`per_replica_loops` 必须变红。

### P2 数据面主备
> **实施状态（2026-10-30）**：代码层已交付（`role` 三值 + 5s 数据面锁 + 条件 bind + `leader` 检查项 + 真 PG 用例与反向用例，见 `progress.md §7 #58`）；部署拆分已交付（Helm `dataPlane.enabled`：data Deployment/Service/NetworkPolicy + 控制面 `role=control` + Ingress `/mcp`，见 §7 #59），手写 `deploy/k8s` 仍保持单容器形态。
- `role` 配置 + 3001 条件 bind + readiness 增 `leader`；
- 验收：`kill -9` leader，standby 在 ≤ 2 个探针周期内接管；期间控制面 200 不受影响；反向用例 —— 去掉锁判断，两进程同时 bind 3001 必须被用例抓到。

### P3（可选）多活
- 仅当数据面吞吐成为瓶颈：共享限流（PG 分钟桶）+ 事务外置 executor 分片；届时另立 v6。

## 9. 与旧稿（MCP 拆分）的关系

旧稿主张「MCP 独立角色 + 内部 HTTP + 令牌透传 + 身份头」，本稿**推翻**，原因三条：

1. 它解决的是**爆炸半径**（S 已解决大半），代价是引入跨进程一致性 —— 用新的不稳定换旧的不稳定；
2. 内部 RPC 会造出一个长期存在的**信任边界**（身份透传、令牌轮换、防伪造），审计与渗透成本持续存在；
3. 真正的根因（状态无主、无版本、无选主）在旧稿里**一条都没修**，拆完照样陈旧、照样限流放水。

保留自旧稿的内容：现状核对中的端口/状态归属事实表、监控指标按 role 打标签的思路。

## 10. 风险与回滚

| 风险 | 对策 |
|---|---|
| 无通知通道（NOTIFY 未实现） | 收敛完全依赖 30s 对账；上界仍满足契约 §34.1，代价是典型时延退化到 ≤30s |
| 咨询锁被连接池回收误释放 | 锁绑定**专用连接**（非业务池），`max_lifetime` 设无限或远大于心跳 |
| 主备切换窗口（秒级） | 数据面探针 `periodSeconds: 5`；窗口写入已知限制 |
| 会话事务在切换时丢失 | 语义写明「会话事务不跨进程生命周期」；客户端收到明确错误码 |
| 版本表写放大 | 每类状态一行，只在写路径更新，QPS 可忽略 |
| 回滚 | 每一步独立 revert；`runtime.role=all` + `leadership.enabled=false` 回到今天形态 |

## 11. 验收定义（DoD）

1. P0 的跨进程收敛用例 + 反向用例双绿（真 PG16，进 `db-tests`：`state_version` / `state_convergence`）；
2. P1 的双进程单写者用例 + 反向用例（`leader::tests` / `per_replica_loops`）；
3. P2 的 `kill -9` 故障注入用例（切换 ≤2 个探针周期，控制面不受影响）——**2026-11-04 暂缓**：开发环境无可用集群，见 `progress.md` §7 #64；已用「断开持锁会话」模拟（语义等价），恢复条件=拿到集群后补测；
4. `helm template` / `kubeconform` / `compose config` 全过；
5. `docs/progress.md` §2/§5.3/§7 同批回改（文档 owner 落笔）。
