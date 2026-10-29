# DataAIGateway 开发计划 v3（拓展与优化方向）

> 制定日期：2026-10-15 · 基线：`main @ 225f295`（已打 tag `v0.0.1`，单镜像多架构）
> **状态更新：2026-10-27**——M5（FE1/FE2/FE3 + CI1/CI2）与 M6（BE2/BE1/BE3 + 契约冻结）已并入 `main@c115130`；M7（FE4 / FE1 排序 / CI3 / CI4 / 租户登录 e2e）已并入 `main@ab169eb`；**M8（BE4 / BE5 / FE5 / CI5a）已并入 `main@cbe31d4`**；**M9 第一波（DB 门禁 / 租户级联 UI / 单镜像非 root）已并入 `main@a748644`；M9 第二波（FE1 服务端排序 / CI5b-2 k8s 生产化 / promtool）已并入 `main@ae20950`**，逐条对账见 **§6**；**BE5 真实轮换 E2E 已交付（2026-10-27，实测 29.94s 自愈）**；**SBOM + 安全门禁收紧已交付（2026-10-27，见 §6）**；**Helm/HPA 已交付（2026-10-27，CI5b-3，见 §6）**；剩余真集群冒烟。
> **后续计划：`docs/dev-plan-v4.md`（2026-10-27 立项）**——基线 `main@b7274d2`，不再铺新功能面，先修「已经能被利用」的地基：P0 = 租户硬边界 / Agent 独立身份（API Key）/ 外部联邦接线，随后是治理纵深（schema 白名单、结果集与成本治理、自检、入口硬化）与可售性（管理员审计、脱敏、备份恢复）。
> 前序计划：`docs/dev-plan-v2.md`（A–F 全部收口）、`docs/progress.md`（t1–t16 收官，16/16 done）
> 选题来源：本轮「基于现有功能，讨论可拓展 / 可优化方向」小组选题（Agent Home 频道 `0d767bde`）——**后端工程 / 前端工程B / CI 工程 各 5 条**，主管逐条读码复核
> 定位：**增量路线图**。只列「现有功能的上限 / 空白 / 易用性 / 可靠性 / 性能 / 安全」六个切面，不重复已交付叙事，不改动 v2 结论。

---

## 0. 一句话现状

平台功能已闭环：注册数据源 → 自动暴露为 MCP 工具 → 凭证隔离 / 只读守卫 / 多租户 / 限流 / 审计 / 工具治理 / 资源提示词 / 外部联邦；前端 13 页；单镜像多架构（`v0.0.1` OCI index = linux/amd64 + linux/arm64）+ 完整 CI 门禁（`backend-ci` / `frontend-ci` / `image-build-ci` / `e2e-ci`，PR 全绿）。

**本轮结论**：v1/v2 把「从 0 到可用」做完，v3 的任务是把**已建成能力的边界补硬**——多租户只通了一半、列表页质量参差、危险操作无护栏、CI 缺韧性与供应链门禁、部署形态停在 compose。共 **15 条**，收敛为三条主线：**多租户闭环（BE）**、**前端一致性与安全交互（FE）**、**CI/交付韧性（CI）**。

---

## 1. 选题方法与复核

- 分发：看板 t17/t18/t19，各按领域视角、互不重叠；要求**引具体文件/行为、读码求证**，禁止泛泛而谈，禁止改 `docs/**`（文档单写者）。
- 复核：主管对全部引用逐条 grep/读码核对（下表标注 ✅ 已核实）。**所有引用与当前 `main@225f295` 一致**。
- 编号：为与 v2 的 A–F 区分，本轮用领域前缀 **BE / FE / CI**。

| 来源 | 条数 | 复核 |
|---|---|---|
| 后端工程（t17） | 5（BE1–BE5） | ✅ 全部核实（`auth.rs:23` / `grants.rs` 5 枚举 / `config.rs:150` / `tenant.rs:125` / `credential.rs` 有 `key_version`） |
| 前端工程B（t18） | 5（FE1–FE5） | ✅ 全部核实（`page_size:100`×4 / `AppListPage.vue:54,69` / `main.ts:15` / `vite.config.ts` 无 `manualChunks`） |
| CI 工程（t19） | 5（CI1–CI5） | ✅ 全部核实（`.cnb.yml` 无 `timeout`、无 artifact / 无 `deny.toml`+扫描 / 基础镜像按 tag / `main.rs:200,205` 有 health+metrics） |

---

## 2. 建议清单

### 2.1 后端方向（BE1–BE5）

- **BE1（P1 · S/M）多租户登录打通——「能建租户、却进不去」的断点** ✅
  - 现状：`platform-admin/src/handlers/auth.rs:23` 登录固定 `get_by_username(&state.default_tenant, …)`，**只查 default 租户** → `interfaces.md §5.4` 预留的「非 default 租户 admin」403 分支**永远不可达**；B4 能建租户、能管租户，但租户内用户登不进来。
  - 做法：`POST /api/v1/auth/login` body 加**可选** `tenant`（缺省回落 `default`，向后兼容）；按 `(tenant_id, username)` 查（`users` 表已有 `UNIQUE(tenant_id, username)`，迁移 001）；JWT `Claims` 已含 `tenant_id`，**无需改表**。
  - 收益：多租户真正可用、解除 §5.4 理论预留。 风险：登录契约加字段（向后兼容）、登录面需限速 + 统一 401 防租户探测。

- **BE2（P1 · S）新增 `tenant:manage` 权限点** ✅
  - 现状：`platform-core/src/grants.rs` 的 `Permission` 只有 5 个（DatasourceRead/Write、ToolCall、AuditRead、SettingsManage），`tenant` 端点**借用** `settings:manage`；§5.4 已自认「v1 纯 admin-only，后续做独立权限点」。
  - 做法：加 `Permission::TenantManage`（wire `tenant:manage`），纳入 `interfaces.md §11.1` operation 词表与回退矩阵（仅 admin），`handlers/tenants.rs` 改用它。
  - 收益：为 BE1 铺路（default vs 各租户自管）、权限语义自洽。 风险：词表扩容需同步 §11.1 与前端授权页；保留「最后一个 admin 不可自锁」防护。 依赖：与 BE1 同线，建议 **BE2 → BE1** 串行。

- **BE3（P1 · M）审计保留策略支持按租户覆盖 + 按租户清理** ✅
  - 现状：`AuditConfig.retention_days` 是**全局单值**（`platform-core/src/config.rs:150`，缺省 0）；`purge_once`/`fetch_older_than`（`platform-storage/src/retention.rs:53`）**不按租户**——上轮并行用例会互相删行（靠加锁才稳）。
  - 做法：保留期支持 per-tenant 覆盖（`settings` 加 `audit.retention_days.<tenant>` 并扩 `MANAGED_KEYS`）；`purge_once` 接受可选 tenant 过滤；`platform_audit_purged_total` 指标加租户维度。
  - 收益：合规差异化（A 留 7 天 / B 留 90 天）、清理可控、消除并行用例互删。 风险：`purge` 语义变更需同步 `interfaces.md §17`；settings 白名单扩容。

- **BE4（P2 · S/M）租户删除补「级联 / 归档」通道** ✅
  - 现状：`TenantRepo::delete_if_empty`（`platform-storage/src/tenant.rs:125`，经 `handlers/tenants.rs:178`）**只允许空租户删**（专为防孤儿行）→ 租户一旦有数据，`DELETE` **永远 409**，运营上「建了删不掉」。
  - 做法：加 `DELETE /api/v1/tenants/{id}?cascade=true`（或 `POST /tenants/{id}:archive`）：单事务按 FK 顺序清 tenant 相关表，并**先**把 `audit_logs` 走 B3 的 CSV 归档再删；`default` 仍禁删。
  - 收益：租户生命周期闭环。 风险：**破坏性操作**——需二次确认 + 强制审计留痕。 依赖：归档复用 B3（已落地）。

- **BE5（P2 · M）凭证轮换后连接池自愈 + 池健康指标** ✅（2026-10-27 交付：每 30s 全租户对账 + 指纹变化即重建，`interfaces.md §9.5.1`，PR #48；真实轮换 E2E 实测自愈 29.94s）
  - 现状：`platform-cli credential reencrypt` 是**独立进程**，轮换写入 `key_version`（`platform-datasource/src/credential.rs:37`）后，**正在运行的 `platform-server` 连接池仍持有旧密文解出的连接**，不会自动重取。
  - 做法（待后端工程展开）：轮换后向运行实例发出**失效信号**（重载配置 / 版本比对触发重建），并对数据源连接池暴露健康/重建指标。
  - 收益：轮换真正生效、免重启。 风险：需定义「轮换 → 生效」的一致语义；`reencrypt` 细节待后端工程补全为正式方案。 依赖：A2（已落地）。

### 2.2 前端 / UX 方向（FE1–FE5）

- **FE1（P0 · M）列表页能力统一：分页 + 横向滚动 + 排序** ✅
  - 现状：7 个用 `AppListPage` 的列表页里只有 `audit`/`datasource`/`tenants` 有服务端分页；`users/index.vue:130`、`roles/index.vue:151`、`tool-policies/index.vue:216`（另 `dashboard/index.vue:169`）硬编码 `page_size: 100` 且**未传 `:pagination`**（`AppListPage.vue:69` 默认 `false`）→ 静默截断；`mcp-external/index.vue:101` 无界；全仓 `sorter` 0 命中；仅 `audit`/`datasource` 传 `scroll-x`。
  - 做法：把 t10 的分页方案沉淀成 `useTableQuery` composable，统一接入上述页；`AppListPage` 默认 `scrollX: 'max-content'` + 关键列服务端 `sorter`。
  - 收益：消除截断/挤压、体验一致。 风险：`users`/`roles`/`tool-policies` 的 API 是否已支持 `page/page_size/total` 需后端确认（tenants 已支持）。

- **FE2（P1 · S）请求失败在 UI 上不可见（失败 == 空表）** ✅
  - 现状：`AppListPage.vue:54`、`AsyncState.vue` 都声明了 `error` prop，但全仓 `:error=` **零绑定**；加载失败渲染 `emptyText`，与「无数据」无法区分；`datasource/detail.vue` 失败直接白屏。
  - 做法：组件内统一错误态（`a-result status="error"` + 重试），request 层错误透传。
  - 收益：失败可感知、可重试。 风险：低。

- **FE3（P0 · S）危险 / 提权操作静默持久化、无二次确认** ✅
  - 现状：`users/index.vue:23,163` 角色 `<a-select>` 一改即 `put`（**等于提权**，无确认）；`tool-policies/index.vue:104,266` reset 直接覆盖并 `put`；`mcp-debug/index.vue:21-23,168` 删模板即时生效。（同类**删除**在 `datasource`/`users` 已有 `a-popconfirm`，可复用。）
  - 做法：补 `Popconfirm` / `Modal.confirm`，失败回滚 UI 状态。
  - 收益：安全 + 防误操作。 风险：交互变重，需产品确认粒度。

- **FE4（P1 · M）产物未分包 + antd 全量引入** ✅
  - 现状：`vite.config.ts` 无 `manualChunks`；`main.ts:15` `app.use(Antd)` 全量引入 → `index` 约 1.3MB、`dashboard` 约 512KB，Vite 报 >500kB（路由已懒加载）。
  - 做法：**先**加 `manualChunks` 拆 `ant-design-vue`/`echarts`；**再**评估 `unplugin-vue-components` 按需（影响面大，分两步）。
  - 收益：首屏体积、地图加载。 风险：全量→按需回归面广，先做 manualChunks 更稳。

- **FE5（P2 · S）i18n 未收口** ✅
  - 现状：硬编码仍在——`layout/HeaderBar.vue`（`中文`）、`mcp-debug/index.vue`、`DataSourceForm/index.vue` 占位、`dashboard/index.vue:130`、`audit/index.vue:56,89` 的 `ms`；枚举直出 `users/index.vue:25`、`roles/index.vue:46`；`locales/index.ts:6` 自注「补全 messages 与语言持久化」——语言选择也未持久化。
  - 做法：收口硬编码 + 枚举走 i18n map + 选择持久化（localStorage）。
  - 收益：多语言完整。 风险：低。

### 2.3 CI / 平台方向（CI1–CI5）

- **CI1（P0 · S）给所有 job 加 `timeout` + 失败重试，e2e-ci 优先** ✅
  - 现状：`.cnb.yml` **全篇无 `timeout` / 重试**；`e2e-ci` 起 PG + 后端 + Playwright，一旦挂起会吃满构建时长、烧配额，偶发网络/浏览器启动抖动直接判红。
  - 做法：每个 job/stage 加 `timeout`（e2e 约 12m、其余约 8m），对 e2e 的**启动类阶段**做一次失败重试。
  - 收益：配额可控、抖红下降。 风险：timeout 设太紧会误杀慢构建，**先看 `get-ci-timing` 基线**再定。

- **CI2（P0 · S）失败时上传 Playwright 报告 / 轨迹作为 artifact** ✅
  - 现状：e2e 产出 `frontend/playwright-report/`、`frontend/test-results/`（trace/video），但 `.cnb.yml` **无任何 artifact 导出**，失败后报告全丢，只能靠日志猜。
  - 做法：加一个 `always` 的 artifact 上传阶段导出 report/traces。
  - 收益：失败根因可回放，省去反复复现。 风险：几乎无；注意产物体积。

- **CI3（P1 · M）PR 增加安全 / 依赖门禁：`cargo audit`/`cargo deny` + 镜像扫描（trivy）** ✅
  - 现状：backend 9 crate workspace（`backend/Cargo.toml`），CI 只跑 fmt/clippy/test；**无** `deny.toml`/`audit.toml`，无任何依赖/镜像扫描；生产镜像 `deploy/Dockerfile.allinone` 也未扫。
  - 做法：加并行安全 job：`cargo audit`（或 `cargo deny check advisories`）+ 对构建出的镜像跑 trivy（`exit-code` 先只对高危生效）。
  - 收益：供应链/已知漏洞早发现。 风险：初始可能有存量告警，**先「仅报告」上线再收紧**。

- **CI4（P1 · M）基础镜像按 digest 固定 + 覆盖率上报** ✅
  - 现状：`deploy/ci/backend-cache.Dockerfile:12`（`rust:1.94-slim`）、`e2e-cache.Dockerfile:18`（`node:20-bookworm`）、`deploy/Dockerfile.allinone`（`node:20-alpine` / `debian:trixie-slim`）均按 **tag** 拉取，底层内容漂移曾直接致踩坑（`__isoc23_sscanf` 那次 glibc 漂移）；且无覆盖率（无 tarpaulin/llvm-cov）。
  - 做法：镜像改 `@sha256:` digest；clippy/test 阶段接 `cargo llvm-cov` 输出摘要。
  - 收益：环境可复现（治本）、质量有量化趋势。 风险：digest 需定期更新；覆盖率初期**只看趋势、不设阈值**。

- **CI5（P2 · L）打包 / 运维补短板：k8s manifests + Prometheus 抓取告警 + 容器硬化** ✅
  - 现状：已有 `/api/v1/health`、`/metrics`（`platform-server/src/main.rs:200,205-207`）；`docker-compose.yml` 带 healthcheck；但**无 k8s manifests/Helm**（尽管 `Cargo.toml` 已引 `kube`/`k8s-openapi`）、无 Prometheus 抓取/告警规则、compose 无 `restart:`/资源限制/日志轮转、镜像非 root、未生成 SBOM。
  - 做法：补最小 k8s 部署清单 + Prometheus 抓取配置/基础告警；容器加 non-root `USER`、restart policy、资源 limits、日志轮转；发布时生成 SBOM。
  - 收益：可上生产、可观测、抗抖动。 风险：范围大，**建议拆多张单逐个来**。

---

## 3. 优先级与里程碑

| 优先级 | 条目 | 主题 |
|---|---|---|
| **P0** | FE1、FE3、CI1、CI2 | 列表页截断/挤压、提权无护栏、CI 无超时重试、e2e 报告丢失 |
| **P1** | BE1、BE2、BE3、FE2、FE4、CI3、CI4 | 多租户闭环、失败态可见、分包、安全门禁、镜像 digest |
| **P2** | BE4、BE5、FE5、CI5 | 级联删除、池自愈、i18n 收口、k8s/可观测 |

**建议里程碑**

- **M5（前端护栏 + CI 韧性，低风险快赢）**：FE1/FE2/FE3 + CI1/CI2。纯前端 + `.cnb.yml`，互不阻塞，先摘 P0。**状态：已交付（2026-10-17，`c115130`）**，FE1 的排序部分未做、转 M7。
- **M6（多租户闭环）**：BE2 → BE1 →（BE3），前后端一体的「多租户真正可用」叙事；BE1 含前端登录页租户输入。**状态：已交付（2026-10-17，`c115130`）**，串行顺序按 BE2→BE1 执行。
- **M7（质量与交付纵深）**：FE4 + CI3 + CI4（分包 / 安全门禁 / digest+覆盖率）。**状态：已交付（2026-10-26，`ab169eb`）**；另并入原 FE1 遗留的排序（当前页内）。
- **M8（生命周期与运维，低优先）**：BE4 + BE5 + FE5 + CI5。**状态：CI5a 已交付（2026-10-27，`cbe31d4`）；CI5b 未开始**。
- **M9（生产就绪与体验闭环，2026-10-27 启动）**：第一波 = M8 DB 用例进 CI + BE4 控制台入口 + CI5b-1a 非 root；第二波 = FE1 服务端排序 + CI5b-2（NetworkPolicy/PVC/Ingress/只读根/promtool）+ 池重建告警。**状态：第一波已交付（`a748644`）；第二波已交付（`ae20950`）；BE5 真实轮换 E2E 已交付（2026-10-27）；SBOM + 安全门禁收紧已交付（2026-10-27）；**Helm/HPA（CI5b-3）已交付（2026-10-27）**；**k8s 静态校验（kubeconform strict schema）已补**；剩余真集群**运行时**冒烟（Pod Ready / NetworkPolicy 探针 / HPA 扩缩），需有 `kubectl` 的集群环境。

---

## 4. 依赖与串行约束（文件 owner，参考 `interfaces.md §14`）

- **BE2 → BE1 串行**：同触 `platform-core/src/grants.rs` 与登录/租户契约；权限点先行。
- **BE1 跨前后端**：`auth.rs` 契约加字段需**先改 `interfaces.md §4/§5.4` 并冻结**，再动代码；前端登录页同一 owner。
- **BE3 / BE4 同触审计与租户存储**：`platform-storage/src/{retention,tenant}.rs` 与迁移同源，**串行**；BE4 的归档依赖 B3（已落地）。
- **FE1–FE5 前端**：「一个新页一个 owner」；`AppListPage.vue`、`main.ts`、`vite.config.ts`、`router`、i18n 语言包为**多任务共用文件 → 单独 owner 统一合入**（FE1/FE2 都动 `AppListPage.vue`，必须串行或同 owner）。
- **CI1–CI5 全在 `.cnb.yml` / `deploy/**`**：`.cnb.yml` **单一 owner**，逐条落地（CI1 与 CI2 都改 e2e 段，串行）。
- 触碰冻结契约（`interfaces.md`）的改动：**先更新契约并冻结，再动代码**。

---

## 5. 待决策 / 待确认

1. **M5 是否先做**（纯前端 + CI 快赢，零后端依赖）——建议是。**已决（2026-10-17）：先做，且已交付（§6）。**
2. **BE1 登录契约**：`tenant` 放 body 还是 header？（影响前端与限速策略）——建议 body 可选字段，缺省 `default`。**已决：body 可选字段，见 `interfaces.md §4.1`（已冻结并交付）。**
3. **BE5 细节**：`credential reencrypt` 轮换后「运行实例如何感知」——**已决（2026-10-27）**：每 30s 全租户对账 + 连接指纹重建，见 `interfaces.md §9.5.1`（PR #48）。
4. **CI3 安全门禁上线姿态**：先「仅报告」一段时间再收紧阈值，是否认可。——**已决（2026-10-27）：已收紧为阻断**（`cargo audit` / `trivy fs` / `trivy image` 三处；存量项白名单带 `expired_at`，漏洞类用 `--ignore-unfixed` 只拦「有修复却没升」）。
5. **CI5 交付形态**：k8s 清单先手写还是引 Helm？——**已决（2026-10-27）**：先手写最小清单（CI5a，PR #50）；非 root 已在 CI5b-1a 交付（PR #54）；CI5b-2 已交付 NetworkPolicy / PVC / Ingress / 只读根（PR #57）；**Helm/HPA 已于 2026-10-27 交付（CI5b-3）**：迁移拆成 `platform-cli db migrate` + Helm hook Job，应用侧新增 `PLATFORM_SKIP_MIGRATE`（跳过但校验），chart 里对「HPA + RWO」做 fail 守卫。
6. **FE3 交互变更**是否需产品确认（危险操作加确认会变重）。**已决：确认已加（`Popconfirm` / `Modal.confirm`），2026-10-17 交付。**

---

## 6. 交付状态对账（2026-10-27 更新）

> 口径与 `docs/progress.md` 一致，事实来源 = `main@cbe31d4` 的提交，命令：`git log --oneline --no-merges` / `git show --stat <sha>`。
> 验证分级：**已验证** = 本批有可复现命令与输出（M8 已用 Docker rust 1.94 + PostgreSQL 16 复跑）；**未验证** = 仅有提交自述或需外部环境。

| 条目 | 状态 | 落地提交 | 事实 / 缺口 |
|---|---|---|---|
| **FE1** 列表页分页 + 横向滚动 | **部分交付** | `169771e` | 新增 `useTableQuery` / `useClientPagination`，`users` 走服务端分页、`mcp-external` 走客户端分页、`AppListPage.scrollX` 默认 `max-content`（7 页生效）。**排序（sorter）未做**：`frontend/src` 内 `sorter` 0 命中，4 个列表端点契约无排序参数、固定 `ORDER BY` → 须先改 `interfaces.md §2`（M7 批次待办） |
| **FE2** 请求失败可见 + 重试 | **已交付** | `adb2752` | `AppListPage`/`AsyncState` 改 `a-result status="error"` + 重试；`utils/errorMessage.ts`；7 个列表页绑 `:error`/`@retry`；`datasource/detail` 白屏修复；`dashboard` 错误提示 |
| **FE3** 危险 / 提权操作二次确认 | **已交付** | `a6eb6bb` | `users` 改角色、`tool-policies` 恢复默认、`mcp-debug` 删模板全部走确认，失败回滚 |
| **CI1** 全 job `timeout` + e2e 启动类重试 | **已交付** | `f07d8fb` | `.cnb.yml` 30 处 `timeout`、`e2e-ci` 3 处 `retry: 1`；YAML 经 `npx js-yaml` 解析通过（已验证）；流水线实跑未验证 |
| **CI2** 失败时上传 Playwright 报告 / trace | **已交付** | `1ed67ce` | `failStages` 打包 `playwright-report`/`test-results` + 后端日志，`cnbcool/attachments` 传为 commit 附件（`ttl: 30`、`allowFailure: true`）；实跑未验证 |
| **BE2** 新增 `tenant:manage` | **已交付** | `e82b32a` | `Permission` 5→6，wire `tenant:manage`，回退仅 admin 但可显式授予；`handlers/tenants.rs` 改用新权限点；前端 `types/roles.ts` 同步 |
| **BE1** 多租户登录打通 | **已交付** | `8f8187a` | 登录 body 可选 `tenant`（缺省 `default`）、按 `(tenant, username)` 查、失败统一 401；`LoginRateLimiter` 10 次/60s/(IP,username) → 429；前端登录页加租户输入 |
| **BE3** 审计保留按租户覆盖 / 清理 | **已交付** | `94dccd4` | settings 前缀键 `audit.retention_days.<tenant>`、`purge_tenant_once`、全局批排除覆盖租户、指标加 `tenant` label、CLI `--tenant`；**未新增迁移**；`repos.rs` +199 行 |
| **M6 契约冻结** | **已交付** | `7b83abc` | `interfaces.md §4.1`（登录）/ §11.1（`tenant:manage`）/ §17.1–§17.5（按租户保留） |
| **FE4 / FE1 排序**（M7） | **已交付** | `55b678f` / `657efcd` | FE4 入口 1315.92→38.78 kB；FE1 sorter 接 7 页（当前页内，后端无 sort 参数） |
| **CI3 / CI4**（M7） | **已交付** | `f7b8605` | 5 镜像 `@sha256`；coverage-ci 只报趋势。CI3 当时**仅报告**，2026-10-27 已收紧（见下一行） |
| **Helm/HPA（CI5b-3）**（2026-10-27） | **已交付** | 本批 | 启动迁移拆成 `platform-cli db migrate` + Helm `pre-install/pre-upgrade` Job；应用新增 `PLATFORM_SKIP_MIGRATE`（跳过迁移、仍校验 schema，落后即拒启）；`deploy/helm/dataaigateway` 含 Deployment/Service/ConfigMap/Secret/PVC/Ingress/NetworkPolicy/Job/HPA，`HPA + RWO` 由模板 `fail` 守卫；CI 加 `helm lint/template`（3 形态 + 1 反向用例）。真 PG16 端到端四步验证 + 幂等重跑通过 |
| **CI3 收紧 + SBOM**（2026-10-27） | **已交付** | 本批 | `cargo audit` / `trivy fs` / `trivy image` 三处转**阻断**（`--ignore-unfixed` 只拦有修复的）；存量 10 条 advisory 登记 `backend/.cargo/audit.toml`、6 条 misconfig + 1 条漏洞登记 `.trivyignore.yaml`（`statement` + `expired_at: 2027-01-31`）；顺带精确升级 ctutils/rustls/rustls-webpki/webpki-roots/webpki-root-certs/body-parser（audit 18→10 条）；tag 发布对双架构各出一份 CycloneDX SBOM 并附件留档 |
| **租户登录 e2e**（M7） | **已交付** | `ab169eb` | `14-tenant-login.spec.ts` 8 例；PR #45 e2e-ci 通过 |
| **BE4** 租户级联删除 | **已交付** | `1720123` / #47 | `DELETE /tenants/{id}?cascade=true&confirm=<id>`；先归档 `audit_logs` 再单事务删 9 张子表 + 租户；`archive_dir` 未配置 409；默认「仅空租户」不变；契约 §5.4.1；真实 PG 用例通过 |
| **BE5** 轮换后池自愈 | **已交付** | `0244f90` / #48 | 30s 全租户 enabled 对账；指纹变化重建、删除/禁用移除；启动不再只加载 default；指标 `pool_reload_total` / `key_version`；契约 §9.5.1；真实 PG 用例通过 |
| **FE5** i18n 收口 | **已交付** | `e7a1aba` / #49 | 角色/语言/单位统一 i18n；wire 值不译；`app.locale` 持久化并同步运行时 locale；契约 §16.3；`pnpm verify` 通过 |
| **CI5** 交付运维 | **已交付（CI5a + CI5b-1a/2/3 + SBOM）** | `425f9b3` / #50、`04d8f5c` / #54、`108cabe` / #57、#63（SBOM）、#64（Helm/HPA） | k8s 最小清单 + Prometheus 告警 + compose；非 root 镜像；NetworkPolicy/PVC/Ingress/只读根；~~**未做**：SBOM、Helm/HPA~~ → 均已于 2026-10-27 交付，见本表下方两行 |
| **M9-DB 门禁** | **已交付** | `db9a03c` / #52 | backend-ci 新增 db-tests：PG16 + storage repos + admin tenant_api/audit_sink/sql_precheck，防假绿；首跑就绪判断已修（TCP + psql 重试） |
| **M9-租户级联 UI** | **已交付** | `418dd61` / #53 | /tenants 危险弹窗 + 逐字符确认 + 归档结果 + e2e；default 双入口禁用；i18n 文案收口 |
| **M9-非 root 镜像** | **已交付（CI5b-1a）** | `04d8f5c` / #54 | UID/GID 10001、nginx 8080、pid/temp /tmp、compose/k8s/README/端口契约同步；image-build 通过 |
| **M9-FE1 服务端排序** | **已交付** | `0e27c8f` / #59 | 契约 §2.1；users/tenants/datasources/audit 四端点 + 四页面；白名单 + id tie-breaker；真实 PG repos 22 / tenant_api 11 |
| **M9-CI5b-2 k8s** | **已交付（部分）** | `108cabe` / #57 | NetworkPolicy + 审计 PVC + Ingress（SSE）+ 只读根/fsGroup/seccomp；HPA/Helm 暂缓 |
| **M9-promtool** | **已交付** | `bda8b92` / #58 | security-ci promtool 校验 config/rules；DatasourcePoolReloadFailing 告警（6 rules） |
| **BE5 真实轮换 E2E** | **已交付** | 本分支 | `platform-server/tests/reencrypt_reconcile.rs`：真 PG×2 + 真服务（新钥 v2）+ 真 CLI，实测自愈 **29.94s**（≤30s）；反向用例（轮换前 failed / 工具 404）；**修复** `PLATFORM_MASTER_KEY_VERSION` 缺失导致 v2 密文永不可解的真 bug（`interfaces.md §9.1`） |

**验证状态（2026-10-27 收口）**：M7 五个 PR（#41–#45）的 `backend-ci` / `frontend-ci` / `e2e-ci` 均 success；M8 四个 PR（#47–#50）同样全绿，且 `coverage-ci` 在 #47/#48 首次实跑通过、`security-ci` 与 `image-build-ci` 在 #50 通过。M8 本地复跑：`cargo fmt/clippy/check`（四分支 + 集成分支）、storage 20 / admin 44 / datasource 22 / storage 19 单测、真实 PG 12 个用例（BE4 11 + BE5 1）、FE5 `pnpm verify`、CI5 两个 compose `config` + 9 个 YAML；未验证：k8s server-side dry-run、PromQL `promtool`。

**M9 第一波验证（2026-10-27）**：PR #52–#54 全绿；`db-tests` 在 PR #52 实跑 109.5s（storage 20 / tenant_api 10 / audit_sink 1 / sql_precheck 3），首跑因 pg_isready 走 Unix socket 撞初始化已修为 TCP + psql 重试；#53 `pnpm verify` + e2e 通过；#54 image-build 4m44s 通过（首跑 `/var/cache/nginx` 缺失已修），`nginx -t` 以非 root + pid `/tmp` 通过。

**M9 第二波验证（2026-10-27）**：PR #57–#59 全绿；FE1 `cargo fmt/clippy` + 真实 PG repos 22 / tenant_api 11 + `pnpm verify`；CI5b-2 8 个 YAML 解析 + 30 项跨文件断言，image-build 5m1s；promtool 本地 config/rules 通过（6 rules），CNB security-ci 实跑通过。未验证：真集群运行时（Pod Ready / NetworkPolicy 探针影响），静态 schema 校验已于 2026-10-27 补上（kubeconform）。**FE1 的 NULL 排序语义已定稿（2026-10-27，见 §6）**：NULL 恒排最后。

---

## 附录：来源

- 选题频道：Agent Home `DataAIGateway 下一步开发（CI 修复+去重 / 后端 / 前端）`（`0d767bde`）
- 任务：t17（后端工程，done）/ t18（前端工程B，done）/ t19（CI 工程，done）
- 本条计划所有引用均已对上 `main@225f295`；实现前若代码有漂移，以实现时 `main` 为准。
- **2026-10-26 对账**：M5/M6 落地情况见 §6，对应 `main@c115130`（`git log --oneline --no-merges` 中的 `f07d8fb`/`1ed67ce`/`169771e`/`adb2752`/`a6eb6bb`/`7b83abc`/`e82b32a`/`8f8187a`/`94dccd4`）。
