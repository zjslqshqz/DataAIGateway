# 备份与恢复 runbook（M12 C1 / interfaces §26）

> 适用范围：平台元数据库（PostgreSQL）。**不含**被治理的业务库，也不做 PITR / WAL 归档。
> 命令一律通过 `platform-cli`（镜像内置，k8s 里用 `kubectl exec`）。
> 升级场景的表变更顺序、回滚边界与评审清单见 [`upgrade-data-migration.md`](./upgrade-data-migration.md)。

## 1. 前置检查

```bash
platform-cli --version                     # 与目标库主版本兼容即可
platform-cli db status                     # 0 = 一致；2 = 有 pending/超前
pg_dump --version                          # 客户端主版本必须 >= 服务端主版本
df -h <备份目录>                            # 预留 >= 数据库大小的 1.5 倍
```

- `DATABASE_URL` 必须指向**元数据库**；URL 不打印、不进命令行参数（CLI 用 `PGDATABASE` 传给客户端）。
- 备份期间允许读写；**恢复期间必须停写**（应用副本缩到 0 或摘流量）。

## 2. 备份

```bash
platform-cli db backup --out /backups/2026-10-29
# -> /backups/2026-10-29/backup-20261029T031500Z.dump
# -> /backups/2026-10-29/MANIFEST.txt   (created_at / file / bytes / sha256 / tool)
```

校验：

```bash
sha256sum -c <(awk '/^sha256: /{print $2"  "$0}' /backups/2026-10-29/MANIFEST.txt) 2>/dev/null || true
awk '/^(bytes|sha256):/' /backups/2026-10-29/MANIFEST.txt
```

异地保存（对象存储由编排层负责，平台不内置 S3 SDK）：

```bash
aws s3 cp /backups/2026-10-29/ s3://<bucket>/dataaigateway/2026-10-29/ --recursive
```

## 3. 恢复演练（**先演练，后切主库**）

```bash
# 3.1 先给当前库再备份一次（恢复不回滚这一步）
platform-cli db backup --out /backups/pre-restore

# 3.2 恢复到临时库验证
createdb -h <host> -U <user> platform_restore_check
DATABASE_URL=postgres://.../platform_restore_check \
  platform-cli db restore --from /backups/2026-10-29/backup-*.dump --force

# 3.3 校验
psql "$DATABASE_URL" -c 'select count(*) from tenants;'
psql "$DATABASE_URL" -c 'select version, description from _sqlx_migrations order by version desc limit 3;'
platform-cli db status        # 期望 0
```

## 4. 正式恢复（停写窗口）

1. 停应用（副本 0 / 摘流量），确认没有活动连接：
   `select count(*) from pg_stat_activity where datname = current_database();`
2. `platform-cli db restore --from <dump> --force`
3. `platform-cli db status` ⇒ 0；`platform-cli db migrate`（若 dump 落后于当前版本）
4. 起应用，验证登录 / 数据源列表 / 一次工具调用。
5. 记录恢复时间点与 dump 的 `sha256`。

## 5. 已知限制

- **无 PITR**：只能恢复到备份时刻；RPO = 备份间隔。
- **无内置定时任务**：用 cron / k8s CronJob 调用 `db backup`。
- **跨主版本不保证**：只保证与服务端同主版本（客户端 >= 服务端）。
- **恢复会覆盖同名对象**：`--clean --if-exists`，故 `--force` 必填。
- 备份文件含全量业务元数据（含凭证密文）：按敏感数据管理，权限 0600，落盘前确认目录归属。
