# 升级与数据迁移指南（已上线客户）

> 适用范围：平台**元数据库**（PostgreSQL）的表结构 / 数据变更，以及已上线部署的版本升级。
> 不适用：被治理的业务库（平台不拥有其 schema，也不代客户迁移）。
> 关联：`interfaces.md` §7 / §9.5 / §17.2 / §19.2 / §26；`backup-restore.md`；`release-runbook.md`。

## 0. 三条底线

1. **先备份，再升级**：没有可校验的备份（`MANIFEST.txt` 的 sha256 对得上）就不动生产库。
2. **向前兼容优先**：同一份 schema 必须能被**升级前和升级后**两个二进制同时读写，滚动升级窗口才安全。
3. **破坏性变更延后一个版本**：删列、改类型、改语义不能和「删代码」同版本发布；先让旧代码完全下线。

## 1. 现有机制（升级前先确认这些事实）

| 机制 | 位置 | 行为 |
|---|---|---|
| 迁移文件 | `backend/crates/platform-storage/migrations/001..019_*.sql` | sqlx **嵌入式**迁移，按版本号升序执行；只有前进脚本，**没有 down 脚本** |
| 迁移入口 | `platform_storage::migrator()` / `Storage::migrate()` | 记录在 `_sqlx_migrations`（含 **checksum**） |
| 启动校验 | `platform-server/src/main.rs` | **先**查「库比二进制新」(`unexpected_applied`)，**再**处理 pending；两个分支都查 |
| 库超前 | 同上 | 拒绝启动：`database schema is ahead of this build: N migration(s) not in this binary: [...]; deploy a newer build or restore a backup` |
| 逃生开关 | `PLATFORM_ALLOW_SCHEMA_AHEAD=1` | 只把上述拒绝降为 `warn`，**不保证**旧代码写得动新 schema（§7 / §19.2） |
| 迁移与启动分离 | `PLATFORM_SKIP_MIGRATE=1` | 副本不迁移、也不做默认租户种子；但仍校验 pending，落后即启动失败 |
| k8s 迁移 | `deploy/k8s/job-migrate.yaml`；Helm `pre-install,pre-upgrade` hook | 一次性 Job 跑 `platform-cli db migrate`（迁移 + 默认租户种子），成功后应用才滚动 |
| 只读体检 | `platform-cli db status [--json]` | 不迁移、不写库；退出码 `0` 一致 / `2` 有 pending 或超前 / `1` 连接或查询失败 |
| 备份恢复 | `platform-cli db backup` / `db restore --force` | 自定义格式 dump + `MANIFEST.txt`（sha256）；**无 PITR**，RPO = 备份间隔 |

> 关键顺序：**先迁移、后滚动应用**。应用带 `PLATFORM_SKIP_MIGRATE=1` 时如果 schema 落后，会直接 CrashLoop——这是有意设计，避免带旧 schema 对外服务。

### 1.1 Docker 部署的启动检查与自动迁移（2026-11-06 新增）

`docker-compose.yml` 的默认部署不需要额外迁移步骤：

0. **时区**：`PLATFORM_TIMEZONE`（IANA，缺省 `UTC`）随容器启动生效；非法名称拒绝启动，见 `interfaces §39`。
1. **入口预检**（`deploy/entrypoint.sh`）：设置 `DATABASE_URL` 时，以固定 2s 间隔、最多 30 次（60s）调用 `platform-cli db status --json` 等待数据库；超时退出 1，交给 `restart: unless-stopped`。预检**不迁移**，只打印 `schema matches this build` 或 `schema drift`，避免与服务器重复迁移。
2. **自动迁移**：未设置 `PLATFORM_SKIP_MIGRATE` 时，`platform-server` 在监听端口前执行 `storage.migrate()` 与默认租户种子；设置后改为只校验，落后即拒绝启动（多副本 / Helm 迁移 Job 形态）。
3. **启动摘要**：迁移后输出一行 `startup preflight`（`version` / `schema_pending` / `schema_unexpected` / `timezone` / `role`），正常为 0/0。
4. **健康检查**：compose 的 healthcheck 同时探 `/api/v1/health`（liveness）、`/api/v1/system/check`（readiness：database / schema / master key / archive / pools / leader）与 MCP 端口；不健康只标记 `unhealthy`，**不会**自动重启（需要外部 watcher，如 autoheal）。

升级命令与回滚：

```bash
platform-cli db backup --out /backups/pre-$(date +%F)   # 容器内或同库可达处
docker compose pull && docker compose up -d              # 启动时自动迁移
docker compose logs app | grep 'startup preflight'       # 确认 0/0
```

回滚仍按 §7：优先恢复备份；仅回滚镜像时，旧二进制会因 schema 超前拒绝启动，临时 `PLATFORM_ALLOW_SCHEMA_AHEAD=1` 只用于只读排障。

## 2. 版本兼容矩阵

设**二进制**内置最高版本为 `N`，**库**已应用最高版本为 `M`：

| 组合 | 含义 | 启动行为 | 处置 |
|---|---|---|---|
| `M = N` | 正常 | 启动 | 无 |
| `M < N` | 库落后（首次升级 / 迁移 Job 未跑） | 无 `SKIP_MIGRATE` 时自动迁移；有 `SKIP_MIGRATE` 时**拒绝启动**并列 pending | 先跑 `platform-cli db migrate`（或 Job） |
| `M > N` | 回滚部署 / 旧镜像 | **拒绝启动**（除 `ALLOW_SCHEMA_AHEAD`） | 见 §7，不要默认打开逃生开关 |

**滚动升级窗口**：旧副本（N-1）与新副本（N）会同时连同一份 schema。因此 **N 的迁移必须让 N-1 仍能正常读写**——这是 §3「先加后删」的直接原因。

## 3. Schema 变更：expand → migrate → contract

把一次「改表」拆成可独立回滚的三步，跨至少两个发布：

| 阶段 | 发布 | 做什么 | 旧代码影响 |
|---|---|---|---|
| **Expand** | N | 加新列（可空 / 有默认）、加新表、加索引；不动旧列 | 无 |
| **Migrate** | N 或 N 之后的一次性 Job | 回填存量数据、双写（代码同时写新旧列） | 无 |
| **Contract** | N+1 或更晚 | 加 `NOT NULL` / 唯一约束、切读新列、删旧列 | 此时旧代码已下线 |

### 3.1 允许 / 禁止

| 操作 | 结论 | 说明 |
|---|---|---|
| `ADD COLUMN`（可空或有默认） | ✅ | 本仓 005/008/010/011/013 均为这种形态 |
| `CREATE TABLE` | ✅ | 新表不碰存量路径 |
| `CREATE INDEX`（小表） | ✅ | 元数据库多数表很小 |
| `CREATE INDEX CONCURRENTLY`（大表，如 `audit_logs`） | ⚠️ | 需在迁移文件首行写 `-- no-transaction`；失败会留下 invalid index，必须人工 `DROP INDEX` 后重跑。首次使用前在 `db-tests` 验证 |
| 直接 `ADD COLUMN ... NOT NULL`（无默认） | ❌ | 存量行无值。改「可空 → 回填 → 加约束」三步 |
| `RENAME COLUMN` / `RENAME TABLE` | ❌ | 旧二进制按旧名读写会立刻报错。改「加新列 + 双写 + 回填 + 切读 + 删旧列」 |
| `DROP COLUMN` / `DROP TABLE` | ⚠️ | 仅当**旧代码已完全下线**且跨 ≥1 个版本；同版本删代码 + 删列会切断回滚路径 |
| 改列类型 / 改语义 | ❌ | 直接 `ALTER TYPE` 会锁表且旧代码不兼容。加新列迁移 |
| 收紧 `CHECK` / 枚举 | ⚠️ | 先加新值，等旧数据清理完再删旧值；反过来会让旧行校验失败 |
| **修改已发布的迁移文件** | ❌ | `_sqlx_migrations` 的 checksum 不匹配，迁移直接失败；只能**新增**迁移修正 |
| 删除 / 重排迁移编号 | ❌ | 已部署环境的历史版本不可回退 |
| 在同一个迁移里做大表全量 `UPDATE` | ❌ | 长事务 + 锁表。拆成独立的分批回填（§4） |

### 3.2 迁移文件约定

- 编号连续（`020_`、`021_` …），文件名小写 + 下划线，一个迁移只做一件事。
- 尽量幂等：`ADD COLUMN IF NOT EXISTS`（历史迁移已这样写）。
- 不写 `BEGIN/COMMIT`（sqlx 默认按事务执行）；确需 `CONCURRENTLY` 时才用 `-- no-transaction`，并在 PR 说明失败清理步骤。
- 不在迁移里读平台配置 / 环境变量（迁移 Job 只挂 `DATABASE_URL`）。

## 4. 数据回填（backfill）

存量客户的数据量不可假设，回填按「可重入、分批、可观测、可中断」设计：

1. **与应用代码解耦**：优先独立迁移或一次性 Job / CLI，不放启动路径。
2. **可重入**：条件写成「只处理未回填的行」（如 `WHERE new_col IS NULL`），重复执行不重复写。
3. **分批**：每批 500–1000 行（参照租户级联归档的 500 行/批），批间提交，避免长事务。
4. **按租户**：跨租户回填按 `tenant_id` 分批、逐租户记录进度；不得绕过租户隔离做全表盲写。
5. **可观测**：每批输出「已处理 / 剩余」计数；失败可从中断点续跑。
6. **完成判据**：剩余 0 行并通过校验查询后，才允许进入 contract 阶段。
7. **校验**：回填前后各跑一次计数 / 抽样对账，结果写进 PR。

> 回填不是「迁移成功」的同义词。迁移只保证 DDL 到位，**数据正确性**必须单独验证。

## 5. 特殊数据的迁移约束

| 数据 | 约束 | 做法 |
|---|---|---|
| **凭证**（`credential_enc` / `key_version` / `credential_ref`） | 三列必须一致镜像；AAD 绑定数据源 `id`，换 id 即解不开 | 主密钥轮换只用 `platform-cli credential reencrypt`（§9.5），**不要写 SQL 手改密文** |
| **审计** `audit_logs` | 只追加；归档 CSV **10 列顺序冻结**（下游按列位读） | 加字段走新列 / 新文件，不改旧列序；`retention_days=0` = 永久保留 |
| **设置** `settings` | `MANAGED_KEYS` 白名单 + `audit.retention_days.<tenant>` 前缀 | 改 key 语义要兼容旧值；未知 key 的写入会被拒（§5.1） |
| **运行态版本** `platform_state_version` | 新增快照 key 需预置行；读侧缺行按 0 处理 | 迁移里 `INSERT ... ON CONFLICT DO NOTHING`，不要假设行一定存在 |
| **租户 / 用户删除** | 有显式级联语义（§5.4.1），删除前归档审计 | 迁移不得绕过级联顺序或跳过归档；不要用 SQL 直接删租户 |
| **用户密码 / API Key** | 只存哈希（Argon2id / 一次性明文仅在签发时返回） | 任何回填不得重置密码或把明文写回；迁移只搬列，不碰哈希语义 |
| **用量** `tool_usage_daily` | 按 UTC 日聚合，跨天自然重置 | 改口径需同时考虑存量行；不要重置历史日期 |

## 6. 标准发布流程

### 6.1 升级前（阻塞项）

1. 确认变更窗口（低峰），通知客户。
2. `platform-cli --version` 与目标版本一致；`pg_dump` / `pg_restore` 客户端主版本必须与 PG 服务端**一致**（§26.1：PG17 客户端对 PG16 服务端会直接报错）。
3. `platform-cli db status` ⇒ **0**（有 pending / 超前先查清）。
4. `platform-cli db backup --out <目录>`，校验 `MANIFEST.txt` 的 `bytes` / `sha256`，异地留存。
5. 在**临时库**演练：恢复备份 → 跑新版本迁移 → 冒烟（登录 / 数据源列表 / 一次工具调用 / 审计 / 用量）。
6. 记录当前镜像 digest，作为回滚目标。

### 6.2 执行（二选一）

**k8s / Helm（推荐，多副本）**

手写清单：

```bash
kubectl -n dataaigateway delete job app-migrate --ignore-not-found
kubectl -n dataaigateway apply -f deploy/k8s/job-migrate.yaml
kubectl -n dataaigateway wait --for=condition=complete job/app-migrate --timeout=600s
kubectl -n dataaigateway set image deploy/app app=<registry>/<repo>/app:<tag>
```

Helm：直接 `helm upgrade` 即可——迁移 Job 是 `pre-install,pre-upgrade` hook，失败则整次发布中止，应用不会滚动到新 schema 上；应用模板自动注入 `PLATFORM_SKIP_MIGRATE=1`。

**compose / 单进程（启动即迁移）**

```bash
platform-cli db backup --out /backups/pre-upgrade
docker compose pull && docker compose up -d
docker compose logs -f app | grep -i migrat   # 观察迁移与启动
```

> 单副本启动时会自动迁移；**不要**多个进程同时对同一库跑 `db migrate`（首次迁移会争 DDL 锁，见 `job-migrate.yaml` 注释）。

### 6.3 升级后

1. `platform-cli db status` ⇒ 0（无 pending / unexpected）。
2. 健康检查：`/api/v1/health`、`/api/v1/system/check` 全绿。
3. 冒烟：登录、数据源列表、一次 `tools/call`、审计落一条、用量页有数。
4. 观察 30 分钟（错误率、连接池、迁移相关日志）；保留旧镜像与备份至少一个发布周期。

## 7. 回滚边界

**应用回滚 ≠ 数据回滚。** schema 只会前进，不会自动后退。

| 场景 | 可行做法 | 代价 / 风险 |
|---|---|---|
| 本次**没有** schema 变更 | 直接回滚镜像 | 无 |
| 有 schema 变更，但新版本只做了 **expand** | 回滚镜像通常安全（旧代码不认识新列，但能正常读写旧列） | 新列数据可能被旧代码忽略 |
| 已执行 **contract**（删列 / 改类型） | 旧镜像无法运行 | 只能前滚修复，或恢复备份 |
| 必须回到旧版本且 schema 已前进 | ① 恢复升级前备份（**会丢备份点之后的数据**）；② 临时 `PLATFORM_ALLOW_SCHEMA_AHEAD=1` 仅用于只读排障 | ① RPO = 备份间隔；② 旧代码写新 schema 可能报错，**不得作为常规回滚** |

**不可逆清单**（执行前必须在 PR 写明）：`DROP COLUMN/TABLE`、类型收窄、`NOT NULL` 失败回填、删除迁移文件、批量覆盖式 `UPDATE`。
**可逆做法**：保留旧列一个版本、回填只写不删、用新表并行而非原地改。

## 8. 验证清单

- [ ] `platform-cli db status` 升级前后均为 0
- [ ] 备份 `sha256` 校验通过，且已在临时库成功恢复
- [ ] 迁移在**真 PG16**（`TEST_DATABASE_URL`）跑过，未静默 skip
- [ ] 回填有批次日志与剩余计数；重复执行结果一致
- [ ] 滚动窗口内 N-1 与 N 各跑一次冒烟（至少接口层）
- [ ] 审计归档仍按 10 列输出；凭证可正常解密（抽一个数据源调用）
- [ ] 回滚方案与不可逆点已写入 PR

## 9. 变更评审清单（PR）

- [ ] 只新增迁移，未修改 / 删除历史迁移
- [ ] 本次只做 expand，或 contract 与代码删除已隔 ≥1 个版本
- [ ] `NOT NULL` 有默认值，或「可空 → 回填 → 加约束」三步齐全
- [ ] 大表索引使用 `CONCURRENTLY` + `-- no-transaction`，并写明失败清理
- [ ] 回填幂等、分批、可观测、按租户
- [ ] 契约同步：`interfaces.md` 对应小节（迁移守卫 §19.2、备份 §26、凭证 §9.5、审计 §17.2）
- [ ] `db-tests`（真 PG16）覆盖；有条件的补「N-1 库 → N 二进制」升级用例
- [ ] 文档同步：本文件 / `backup-restore.md` / `release-runbook.md`
- [ ] 回滚路径与不可逆点写明

## 10. 已知缺口（据实记录）

- **无 down migration**：只能前滚或恢复备份；不要期待 `db migrate --down`。
- **无 PITR / WAL 归档**：RPO = 备份间隔；恢复只能到备份时刻。
- **跨 PostgreSQL 主版本不保证**：只保证与备份/恢复客户端同主版本。
- **无自动化「上一版本库 → 新版本」升级用例**：当前靠临时库手工演练 + `db-tests`；新增迁移时建议补一条。
- **`PLATFORM_ALLOW_SCHEMA_AHEAD` 只绕过启动检查**：不改变运行时兼容性。
- **控制面多副本**：限流 / 配额按副本计，升级时不要用扩容掩盖迁移问题。

## 11. 一页速查

```bash
platform-cli db status                 # 0 = 一致；2 = pending/超前
platform-cli db backup --out /backups/pre-upgrade
platform-cli db migrate                # 与应用启动时的迁移等价（含默认租户种子）
platform-cli db restore --from <dump> --force
platform-cli credential reencrypt --from-version N   # 主密钥轮换，勿手改密文
```

---

> 变更记录：2026-11-06 首版（覆盖 sqlx 001–019、§19.2 迁移守卫、§26 备份恢复、§9.5 凭证轮换、§17.2 审计归档）；同日补充 §1.1 Docker 启动检查与自动迁移。
