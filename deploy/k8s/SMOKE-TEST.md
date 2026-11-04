# K8s 真集群冒烟（runbook）

> 目的：把「只能在真集群验证」的部分集中成一份可执行清单，跑之前先对一遍前置条件。
> 静态能验的已经在 CI 覆盖：`helm lint/template` + `kubeconform -strict`（k8s 1.31 schema，
> 含未知字段）+ `promtool`，见 `.cnb.yml` 的 `security-ci`。
>
> **状态（2026-11-04）：未执行 / 暂缓。** 当前开发环境无可用集群与 `kubectl` / `helm` /
> `kubeconform`，本清单全部**运行时**项待有集群后执行，结果回填第 5 节记录表。
> 背景与恢复条件见 `docs/progress.md` §7 #64。

## 1. 执行前提（缺一不可）

### 1.1 集群

| 前提 | 为什么 | 怎么确认 |
|---|---|---|
| Kubernetes **≥ 1.21** | NetworkPolicy 用 `kubernetes.io/metadata.name` 自动标签匹配命名空间 | `kubectl version` |
| 可创建 Namespace / Deployment / Service / PVC / Ingress / NetworkPolicy / Job / HPA | 部署形态本身 | `kubectl auth can-i create <kind> -n <ns>` |
| 有默认 StorageClass（或显式传 `persistence.audit.storageClassName`） | 审计归档 PVC 要能绑定，否则 Pod 卡 Pending | `kubectl get sc` |
| **跑 HPA 时**：metrics-server 已装且 `kubectl top pods` 有数据 | HPA v2 读 Resource 指标，没有 metrics 只会 `unknown` | `kubectl top nodes` |
| **跑 HPA 时**：存储类支持 **ReadWriteMany** | 归档卷要被多副本同时挂载；RWO 会 Multi-Attach | `kubectl get sc -o yaml`（看 `accessModes`） |
| 节点架构与镜像一致（amd64 / arm64） | 发布是多架构 manifest，但自建镜像可能只有单架构 | `kubectl get nodes -o wide` |

### 1.2 客户端工具（在能访问集群的机器上）

- `kubectl` ≥ 1.27（与服务端相差不超过 ±1 小版本）
- `helm` ≥ 3.14
- `curl`（探活）、`openssl`（生成密钥）

### 1.3 镜像

- 已推送的 `<registry>/<repo>/app:<tag>`；建议用 **tag 发布产物**（`<image>@sha256:…` 固定 digest）
- 镜像内**必须**同时有 `platform-server` 与 `platform-cli`（CI5b-3 起）。老镜像没有 CLI，
  迁移 Job 会以 `exec: platform-cli: not found` 失败。确认：

  ```bash
  docker run --rm --entrypoint /usr/local/bin/platform-cli <image> --version
  ```

### 1.4 数据库

- PostgreSQL **16**，网络从集群可达（NodePort / 内网 / 托管实例均可）
- 账号要有 **DDL 权限**（迁移 001–008 会建表 / 索引 / 约束）
- 空库或可迁移的库；DSN 需要时带 `sslmode=require`

### 1.5 Secret（三个必需 key）

| key | 取值 | 缺了会怎样 |
|---|---|---|
| `jwt-secret` | 任意足够长的随机串 | 登录/鉴权不可用 |
| `master-key` | **base64 编码的 32 字节**（`openssl rand -base64 32`） | 后端 fail-fast 拒绝启动 |
| `database-url` | `postgres://<user>:<pass>@<host>:5432/platform` | 连不上库，启动失败 |
| `bootstrap-admin-password`（可选） | 首次建管理员用 | 不建号，需手动 `platform-cli user add` |

### 1.6 组件命名空间（与 NetworkPolicy 白名单对齐）

- Ingress：`ingress-nginx`（或 `--set ingress.className=<你的 class>`）
- 监控：`monitoring`（或 `--set networkPolicy.monitoringNamespace=<实际>`）
- **CNI 若按策略执行 kubelet 探针**（Cilium 等）：必须 `--set networkPolicy.allowKubeletProbes=true`
  并 `--set networkPolicy.kubeletCidr=<节点/Pod 网段>`，否则探针被拒 → Pod 反复重启（见 §4）

## 2. 执行步骤

```bash
# 0) 变量（镜像用 digest 固定：tag 会被重指，digest 不会）
NS=dataaigateway
REPO=<registry>/<repo>/app
DIGEST=sha256:<digest>   # 取法：docker buildx imagetools inspect <repo>:<tag> --format '{{.Manifest.Digest}}'

# 1) 命名空间 + Secret（值不落盘）
kubectl create namespace "$NS"
kubectl -n "$NS" create secret generic dataaigateway-secrets \
  --from-literal=jwt-secret="$(openssl rand -base64 48)" \
  --from-literal=master-key="$(openssl rand -base64 32)" \
  --from-literal=database-url="postgres://<user>:<pass>@<host>:5432/platform"

# 2) 安装（迁移 Job 是 pre-install hook，先于应用）
helm upgrade --install dataaigateway deploy/helm/dataaigateway -n "$NS" \
  --set image.repository="$REPO" --set image.digest="$DIGEST" \
  --set ingress.host=app.example.com

# 3) 观测迁移 Job
kubectl -n "$NS" logs job/app-migrate --tail=50
kubectl -n "$NS" get job app-migrate

# 4) 应用就绪
kubectl -n "$NS" rollout status deploy/app --timeout=180s
kubectl -n "$NS" get pods -o wide

# 5) 探活（不依赖 Ingress）
kubectl -n "$NS" port-forward svc/app 8080:80 &
curl -s http://127.0.0.1:8080/api/v1/health          # liveness：进程存活
curl -s http://127.0.0.1:8080/api/v1/system/check    # readiness：依赖自检（§31）

# 6) 指标
kubectl -n "$NS" port-forward svc/app 15020:15020 &
curl -s http://127.0.0.1:15020/metrics | head

# 7) 只读根自检（应当只有下面这些可写挂载）
kubectl -n "$NS" exec deploy/app -- mount | grep -E \
  "tmp|nginx|dataaigateway" || true
```

### HPA（可选）

```bash
helm upgrade dataaigateway deploy/helm/dataaigateway -n "$NS" --reuse-values \
  --set autoscaling.enabled=true \
  --set persistence.audit.accessMode=ReadWriteMany
kubectl -n "$NS" get hpa -w
# 压测（另开窗口）
kubectl -n "$NS" run load --rm -it --image=busybox:1.36 --restart=Never -- \
  sh -c "while true; do wget -q -O- http://app.$NS.svc/api/v1/health; done"
```

## 3. 判定标准

| 项 | 命令 | 期望 |
|---|---|---|
| 迁移幂等 | `helm upgrade` 连跑两次 | 两次都成功；Job 日志先是 `created tenant`、第二次 `already present` |
| 副本无迁移 | `kubectl logs deploy/app \| grep SKIP_MIGRATE` | 出现 `PLATFORM_SKIP_MIGRATE is set → migrations and seeding are skipped` |
| schema 落后会拒启 | 用空库 + `migrate.enabled=false` 起一次 | Pod CrashLoop，日志含 `still pending: [1, 2, …]`（**这是预期**） |
| 健康 | `curl …/api/v1/health` | `{"code":0,"data":{"status":"ok"}}` |
| 自检 | `curl …/api/v1/system/check` | HTTP 200、`data.status=ok`、五项 `checks` 全 `ok=true` |
| 依赖降级 | 把 DB 停掉后 `curl …/api/v1/system/check` | HTTP **503**、`data.status=degraded`、`database.ok=false`；Pod 变 **NotReady** 但不重启 |
| 指标 | `curl …/metrics` | 有 `platform_` 前缀指标（如 `platform_datasource_health`） |
| 只读根可用 | Pod 稳定 Running 且无 `Read-only file system` | 迁移/查询/审计归档（写 CSV）都正常 |
| NetworkPolicy | 从其它命名空间的 Pod `curl` app:8080 | 超时/拒绝（预期）；Ingress 进来正常 |
| HPA | 压测后 `kubectl get hpa` | `TARGETS` 有数值；副本数上调后仍全部 Ready（RWX 生效） |

## 4. 已知坑（踩了先看这里）

| 现象 | 原因 | 处理 |
|---|---|---|
| `job/app-migrate` 创建失败：`field is immutable` | Job spec 不可变 | `kubectl delete job app-migrate --ignore-not-found` 后重跑（Helm 的 `before-hook-creation` 已处理，手写清单要手动删） |
| Pod CrashLoop，日志 `N migration(s) are still pending` | 没跑迁移 Job（或 `migrate.enabled=false`） | 先跑 `platform-cli db migrate`；这是**有意的**防呆，不是 bug |
| Pod `CreateContainerConfigError` | Secret 缺 key（`master-key`/`jwt-secret`/`database-url`） | `kubectl describe pod` 看缺失 key |
| Pod 反复重启但容器内探活正常 | NetworkPolicy 拒了 kubelet → 3000（Cilium 类 CNI） | `--set networkPolicy.allowKubeletProbes=true --set networkPolicy.kubeletCidr=<网段>` |
| 第二个副本 `Multi-Attach error` | 审计卷 RWO 跨节点 | 换 RWX 存储类，或保持单副本（chart 的 `autoscaling + RWO` 会在渲染期直接 fail） |
| HPA `TARGETS: <unknown>` | 没装 metrics-server / Pod 未就绪 | `kubectl top pods` 验证；检查 readinessProbe |
| Ingress 502 | Ingress class 不对，或 Service 端口写错（应为 80 → 8080） | `kubectl get ingressclass`；`kubectl describe ingress app` |
| 审计归档写入失败 → 级联删除 409 | `audit.archive_dir` 不在可写卷上 | 确认 PVC 挂到 `/var/lib/dataaigateway/audit`，且 `fsGroup: 10001` |

## 5. 结果记录

| 日期 | 集群 / K8s 版本 | 镜像 digest | 迁移 Job | 健康 | NetworkPolicy | HPA | 结论 |
|---|---|---|---|---|---|---|---|
|  |  |  |  |  |  |  |  |
