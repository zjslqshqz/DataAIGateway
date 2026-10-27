# dataaigateway Helm chart

单镜像（nginx + platform-server）部署单元。与 `deploy/k8s/` 的手写清单**二选一**：
两者资源名对齐（`app` / `app-config` / `app-audit` / `app-migrate`），便于迁移。

## 安装

```bash
# 1) 先建 Secret（值不落盘）
kubectl create namespace dataaigateway
kubectl -n dataaigateway create secret generic dataaigateway-secrets \
  --from-literal=jwt-secret="$(openssl rand -base64 48)" \
  --from-literal=master-key="$(openssl rand -base64 32)" \
  --from-literal=database-url="postgres://<user>:<pass>@<host>:5432/platform"

# 2) 安装/升级
helm upgrade --install dataaigateway deploy/helm/dataaigateway \
  -n dataaigateway \
  --set image.repository=<registry>/<repo>/app --set image.tag=<tag> \
  --set ingress.host=app.example.com
```

## 迁移模型（重要）

应用进程**不再**在启动时迁移。每次 `helm upgrade` 会先跑 hook Job `app-migrate`：

```bash
kubectl -n dataaigateway logs job/app-migrate   # 迁移 + 默认租户种子
```

Job 成功后应用才滚动；应用侧带 `PLATFORM_SKIP_MIGRATE=1`，启动时会比对
`_sqlx_migrations`，**schema 落后就拒绝启动**（宁可 CrashLoop 也不带病对外）。
因此多副本启动是安全的 —— 这是能开 HPA 的前提。

`migrate.enabled=false` 时不渲染 Job、也不注入 `PLATFORM_SKIP_MIGRATE`，回到旧的
「启动即迁移」行为（只适合单副本）。

## HPA

```bash
helm upgrade dataaigateway deploy/helm/dataaigateway -n dataaigateway \
  --reuse-values --set autoscaling.enabled=true \
  --set persistence.audit.accessMode=ReadWriteMany
```

硬前提：

1. **审计归档卷必须 RWX**（`persistence.audit.accessMode=ReadWriteMany`）。RWO 卷跨节点
   挂载会 Multi-Attach；`autoscaling.enabled=true` + `ReadWriteOnce` 会直接渲染失败。
2. **后台循环随副本各跑一份**（审计保留清理、数据源池对账）；池对账幂等，审计清理按
   租户分段且删除幂等，但归档 CSV 可能重复导出。限流桶与进行中的查询是进程内存态，
   扩缩容会重置。

## 关键 values

| 值 | 默认 | 说明 |
|---|---|---|
| `image.repository` / `image.tag` | 占位 / `appVersion` | 制品镜像 |
| `image.digest` | `""` | 设置后忽略 tag，渲染成 `repo@sha256:…`（生产推荐） |
| `fullnameOverride` | `app` | 资源名前缀，与手写清单一致 |
| `secrets.existingSecret` | `dataaigateway-secrets` | 引用现成 Secret（推荐） |
| `secrets.create` | `false` | 由 chart 生成 Secret，仅本地演示 |
| `migrate.enabled` | `true` | 渲染迁移 Job 并注入 skip 开关 |
| `persistence.audit.accessMode` | `ReadWriteOnce` | 开 HPA 时必须改 RWX |
| `persistence.audit.existingClaim` | `""` | 复用旧 PVC（从手写清单迁移时用） |
| `autoscaling.enabled` | `false` | 开 HPA（v2，CPU 70%） |
| `ingress.enabled` / `ingress.host` | `true` / 占位 | 外部入口（SSE 超时注解已内置） |
| `networkPolicy.enabled` | `true` | 默认拒绝 + 入口控制器/监控白名单 |
| `config` | `config/default.yaml` 同构 | 原样渲染成 ConfigMap 的 `default.yaml` |
