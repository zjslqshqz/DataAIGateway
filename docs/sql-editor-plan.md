# S0 Spike + 计划书：SQL 编辑器（TiSQLEditor）替换调用面板 textarea

> 日期 2026-11-30 · 状态：**P0–P3 已落地并合并**（AI widget 不做；数据源侧 AI 辅助见 `docs/datasource-ai-assist-plan.md`）
> 关联：`docs/interfaces.md §13`（前端依赖禁令）、`§15.3`（SQL 输入不做语法高亮、引入编辑器需先走依赖评审）
> 目标：把 MCP 工具调用面板里输入 `sql` 的等宽 `<textarea>` 换成带语法高亮、补全、行号的 SQL 编辑器。


## 0. 实施状态（2026-11-30，上下文交接）

> 当前 `main`：`4af69d8`（#351）。Issue #335（异常数据源解耦 + TOTP）已关闭。
> 工作区剩余的 `dataaigateway-*.md` 为未跟踪审查报告，不属于本功能。

| 阶段 | 交付 | PR |
|---|---|---|
| P0 | 调研 + 计划书 | #339 |
| P1 | TiSQLEditor 接入（自研 Vue 适配、懒加载、方言/主题、关键字/表名补全） | #340 |
| P2 | 列补全 + 当前语句 + 行内诊断 | #341 |
| P2 | 多 schema/分页 → 改为 FROM/JOIN **按需列加载** + 进度 | #342 → #343 |
| P2 | 全 schema 表名目录（§53） | #344 |
| P3 | SQL 格式化（sql-formatter 15.10.0） | #348 |
| P3 | SQL 执行历史（本地、可复用） | #349 |
| P3 | 多标签草稿（新增/切换/关闭/持久化） | #350 |
| P3 | 标签重命名（双击）+ 拖拽排序 | #351 |
| 测试 | MySQL/SQLite 跨库补全 e2e + local-all MySQL 编排 | #346 |
| 记录 | 全量 local-all e2e 结果 | #345 / #347 |

**最新验证**：`cargo test --workspace` 59 suites / 623 passed；真 PG16 `db-tests.sh` 149 passed；前端 `pnpm verify` 全绿；完整 `local-all` e2e **63 passed / 4 skipped（3.1m）**（含 SQLite/MySQL 跨库补全、格式化、历史、多标签/重命名/拖拽）。产物：`sql-editor` 537.74 kB / gzip 172.97 kB，`vendor` 49.86 kB。

**关键实现位置**
- 编辑器/面板：`frontend/src/components/SqlEditor/index.vue`、`frontend/src/views/mcp-tools/components/ToolInvoker/index.vue`
- 补全：`frontend/src/composables/useSqlSchema.ts`、`utils/sqlTables.ts`
- 历史/草稿：`utils/sqlHistory.ts`、`utils/sqlTabs.ts`
- 后端：`platform-admin/src/handlers/datasource.rs`（§52/§53 端点）、`dto.rs`、`router.rs`、`state.rs`
- 契约：`interfaces.md §13/§15.3/§52/§53`；进度：`progress.md #140`

**遗留 / 下一步**
- AI widget 未做（默认排除：额外网络/隐私面）；多标签页之间不同步、无服务端共享；拖拽未适配触屏。
- 表名目录上限 100 schema / 2,000 表；列补全按 FROM/JOIN 解析（CTE/别名/子查询为 best-effort）；TiSQL npm 0.0.x 停更，已精确锁版本并保留纯 CodeMirror 6 回退。
- 续做：从最新 `main` 拉分支；按 §3 验证矩阵与 `deploy/ci/local-all.sh` 跑本地矩阵（e2e 会起 PG16 + MySQL 8.0）。

## 1. 结论

**技术可行，推荐路线 A：依赖 TiSQLEditor 的「核心实例 + 扩展」，自研一个约 100 行的 Vue 3 适配组件，不直接使用官方 `@tidbcloud/tisqleditor-vue` 包装。**

理由：

1. 官方 Vue 包装（0.0.6）**没有 `v-model` / 文档变更事件**，`doc` 只在实例创建时生效；换工具、载入模板、回放参数都无法同步内容。核心包 `createSQLEditorInstance` 暴露 `EditorView` 与 `changeTheme/changeSQLConfig/getCurStatements`，自研薄适配层更可控。
2. 本仓是 Vue 3.5 + Vite 8；Vue 包装 peer 仅要求 `vue ^3.4.31`，TiSQL 全链路基于 CodeMirror 6。已在 /tmp 做最小 Vite 工程验证：**构建通过**，产物 **517.57 kB（min）/ 173.50 kB（gzip）**（含 Vue 运行时；编辑器部分估算约 450 kB / 155 kB）。
3. 编辑器只改变「输入体验」，**不改变执行链**：`POST /mcp/sql/precheck` 仍做只读预检，`execute_query` / `execute_statement` 的服务端 guard、策略、审计全部不变。

三条前提（需确认/随实现满足）：

- **修订依赖契约**：`§13 / §15.3` 明确「不得引入新的 npm 依赖」「引入编辑器需先走依赖评审」；本文件即评审材料，实施 PR 必须同批修订 §15.3（§13 保留「24h 新包」供应链约束，本次候选包均早于 2024 年发布，不触发 24h 规则）。
- **锁版本 + 供应链扫描**：TiSQL 系列 npm 包停留在 **0.0.6 / 0.0.7（2024-07 ~ 2024-10）**，上游仓库仍活跃（最近 push 2026-11-07）。必须精确锁版本、提交 lockfile、跑前端依赖审计；不接受浮动 `^` 升级。
- **补全分级交付**：P1 先做「关键字 + 表名」补全（复用现有 `db://<ds>/tables` 资源）；「列名」补全需要新的元数据端点与缓存，放 P2（见 §6）。

备选路线 B（**纯 CodeMirror 6**，不引入 TiSQL 包）作为评审不通过时的回退：适配层接口保持不变，仅替换底层扩展；代价是「当前语句/选中语句」解析与 TiSQL 风格补全需自己实现（见 §5.2）。

不推荐：官方 Vue 包装直接接入（生命周期/文档同步缺口）、Monaco（体积与 Worker 成本过高）、Ace（老、社区弱）。

## 2. 现状与范围

| 项 | 现状 |
|---|---|
| 唯一 SQL 输入 | `frontend/src/views/mcp-tools/components/ToolInvoker/index.vue:44-53`，`a-textarea` + `data-testid="sql-input"` |
| 适用工具 | `<ds>_execute_query`（只读，服务端只允许单条 SELECT/SHOW/EXPLAIN）与 `<ds>_execute_statement`（特权写，可多语句） |
| 预检 | 输入去抖 400ms → `POST /api/v1/mcp/sql/precheck`（`ToolInvoker` L309-337；`frontend/src/api/mcp.ts:87`） |
| 数据源反解 | `frontend/src/utils/mcpTools.ts::datasourceOf`（工具名 `<ds>_<base>`） |
| e2e 依赖 | `frontend/e2e/05-readonly-guard.spec.ts:19`、`11-invoke-panel.spec.ts:20-51` 直接 `getByTestId('sql-input').fill(...)` |
| 契约约束 | `interfaces.md §15.3`：当前「不做语法高亮（无 Monaco/CodeMirror 可用）」；真正编辑器需先做依赖评审 |
| 其它 textarea | 数据源表单/平台页的 textarea 不是 SQL 输入，**不在本次范围** |

目标：仅替换 `sql` 字段的输入组件；模板保存/回放、预检、执行按钮、错误分类、写工具高危提示保持不变。

## 3. 验证环境与实测

| 项 | 值 |
|---|---|
| 运行时 | Node **26.3.0** / pnpm 12.23（corepack） |
| 构建 | Vite **8.4.0** + `@vitejs/plugin-vue` 6.0.11 |
| Vue | **3.5.46**（仓库 `^3.5.44`，满足 peer `^3.4.31`） |
| 编辑器 | `@tidbcloud/tisqleditor@0.0.6` + `...-vue@0.0.6` + `...-themes@0.0.6` + `...-sql-autocomplete@0.0.7` |
| CodeMirror | view 6.44.2 / state 6.7.6 / lang-sql 6.10.0 / autocomplete 6.20.4 / commands 6.3.3 / language 6.13.1 / lint 6.9.8 / search 6.7.3 |
| Spike 工程 | `/tmp/tisql-spike`（**未入库**，约 40 行 Vue 组件） |

实测结果：

| # | 检查 | 结果 |
|---|---|---|
| 1 | Vue 3.5 + Vite 8 构建 TiSQL（编辑 + 补全 + 主题） | **通过**，`vite build` 140ms |
| 2 | 产物体积 | **517.57 kB min / 173.50 kB gzip**（含 Vue；编辑器约 450 kB / 155 kB） |
| 3 | 依赖树 | **61 个包**；运行时依赖许可全为 **MIT**（spike 中非 MIT 仅 Vite/TS 构建工具：lightningcss MPL-2.0、typescript Apache-2.0） |
| 4 | 方言 | `@codemirror/lang-sql` 导出 `PostgreSQL / MySQL / SQLite`，覆盖本项目三种数据源 |
| 5 | 补全扩展 | `@tidbcloud/codemirror-extension-sql-autocomplete@0.0.7` 独立包，需 `basicSetupOptions.autocompletion: true` 或自行挂载 |
| 6 | 维护/生态 | npm 最新版本停在 2024；周下载 32~102；GitHub 17 stars、最近 push 2026-11-07、MIT、未归档 |

**未验证**：真实浏览器中的渲染/输入/补全交互（需接入仓库后跑 e2e）、大 schema（数千表）下的补全性能、移动端。

### 3.1 官方 Vue 包装的 API 事实（决定不直接用）

Props：`editorId / doc / basicSetupOptions / sqlConfig / theme / extraExts / extraData / class`；**无 emit、无 slot、无 `update:doc`**。

- `doc` 只在实例创建时使用；之后父组件改 `doc` 不会更新编辑器。
- 实例缓存在 `EditorCacheProvide` 的 `inject('editor-cache')` 中；卸载时只清空缓存，不自动从 DOM 移除实例。
- 读取内容需自己 `inject` 缓存 → `instance.editorView.state.doc.toString()`；写入需 `view.dispatch({ changes })`。
- `inject` 返回值无类型，需要 `as EditorCache`。

结论：包装层省不了文档同步/生命周期代码，反而多一层不可控缓存；自研适配层更简单。

### 3.2 核心实例 API（P1 直接使用）

```ts
createSQLEditorInstance({
  editorId, doc,
  basicSetupOptions?: { autocompletion?: boolean, ... },
  sqlConfig?: SQLConfig,       // { dialect, schema, tables?, defaultSchema, upperCaseKeywords }
  theme?: Extension,           // bbedit | oneDark | 自定义
  extraExts?: Extension,       // 注入 updateListener / lineWrapping / lint
}) -> SQLEditorInstance

instance.editorView            // EditorView，挂到容器
instance.changeTheme(ext)
instance.changeSQLConfig(cfg)  // 内部 reconfigure lang-sql
instance.getAllStatements() / getCurStatements() / getNearbyStatement()
```

注意：核心默认 `dialect = MySQL`、`basicSetup.autocompletion = false`，且默认已挂 `sqlParser()` / `curSql()`；`extraExts` 追加在最后。

## 4. 推荐集成设计（P1）

### 4.1 新组件 `frontend/src/components/SqlEditor/SqlEditor.vue`

自研 Vue 3 适配层，接口保持与现有 textarea 等价：

```ts
props: {
  modelValue: string
  dbType: 'postgres' | 'mysql' | 'sqlite'
  schema?: SQLConfig['schema']   // 可空：未加载时只做关键字补全
  theme: 'light' | 'dark'
  disabled?: boolean
}
emits: {
  'update:modelValue': [value: string]
  ready: [instance: SQLEditorInstance]
}
expose: { setValue(v: string), getValue(): string, focus() }
```

实现要点：

1. `onMounted` 调 `createSQLEditorInstance`，把 `editorView.dom` 挂到容器；`onBeforeUnmount` 调 `editorView.destroy()`。
2. `extraExts` 注入：
   - `EditorView.updateListener.of(u => { if (u.docChanged) emit('update:modelValue', u.state.doc.toString()) })`
   - `EditorView.lineWrapping`（长 SQL 不横向溢出）
   - 可选 `sqlAutoCompletion()`（补全 UI）
3. 外部值同步：`watch(modelValue)`，与 `view.state.doc.toString()` 不同则 `view.dispatch({ changes: { from: 0, to: len, insert }, annotations: Transaction.addToHistory.of(false) })`，避免模板载入产生大量撤销记录。
4. `watch(dbType)` → `instance.changeSQLConfig(buildSqlConfig(dbType, schema))`；`watch(theme)` → `changeTheme(bbedit | oneDark)`。
5. `data-testid="sql-editor"` 放在容器；e2e 用 `.cm-content` 输入（见 §7）。
6. 禁止 `v-html` 渲染 SQL；CodeMirror 以文本节点渲染，天然转义。

### 4.2 `ToolInvoker` 接入

- 用 `defineAsyncComponent(() => import('@/components/SqlEditor/SqlEditor.vue'))`，**编辑器代码只在打开 SQL 工具时加载**，不进入首屏 chunk。
- 替换 L44-53 的 `a-textarea`：`v-model="model.sql"`、`:db-type="datasource.db_type"`、`:schema="schemaConfig"`、`:theme="appStore.themeMode"`。
- `model.sql` 继续作为唯一数据源：模板载入 / 回放 prefill / 切换工具时由现有逻辑改 `model.sql`，适配层 watch 后同步到编辑器。
- 预检 watch 与提交逻辑不动（仍读 `model.sql`）。
- 写工具 `execute_statement` 保留高危 alert；只读工具保留预检标签。
- 获取数据源：`datasourceOf(tool.name)` → `GET /api/v1/datasources/{id}`（需 `datasource:read`，viewer 默认具备）；失败时降级为 MySQL 方言 + 关键字补全，不阻塞输入。

### 4.3 方言与主题映射

| 数据源 | `@codemirror/lang-sql` |
|---|---|
| postgres | `PostgreSQL` |
| mysql | `MySQL`（默认，注意 MariaDB 也可用） |
| sqlite | `SQLite` |

主题：`appStore.themeMode === 'dark' ? oneDark : bbedit`，与现有 `data-theme` 切换同源。

### 4.4 补全数据（P1：表级）

复用现有 MCP 资源镜像，**不新增后端接口**：

1. `GET /api/v1/mcp/resources` 取 `db://<ds>/schemas`、`db://<ds>/tables` 资源项（已按租户/授权可见性过滤）。
2. `POST /api/v1/mcp/resources/read { uri: 'db://<ds>/tables' }` 返回 `TableInfo[]`（`schema/name/table_type`）。
3. 组装 `SQLConfig.schema = { [schema || 'main']: { [table]: [] } }`，同时保留关键字补全。
4. 前端按数据源缓存 5 分钟；失败/为空时只做关键字补全，不打断输入。
5. 上限：最多取/展示 2,000 张表（超出截断并提示），避免大库一次灌入过多补全项。

该路径的权限与现有 `resources/read` 一致（跨租户 404、无授权 403），不新增数据暴露面。

### 4.5 P2：列级补全 + 当前语句

- 新增 `GET /api/v1/datasources/{id}/schema`（契约 additive，建议 §52）：`DatasourceRead` 权限、租户内 404、服务端缓存 300s，返回 `schemas + tables[{schema,name,type,columns:[{name,type}]}]`；底层复用 `adapter.inspect_metadata`（已有分页/按表聚合能力），限制单次表数量并提供 cursor。禁止返回行数据。
- 前端按需拉取（打开编辑器/切换数据源时），组装完整 `SQLConfig.schema` 启用列补全；大库按 schema/表名懒加载。
- 「执行选中/当前语句」：用 `instance.getCurStatements()` / `getNearbyStatement()` 取 SQL；只读工具仍只允许单条（服务端校验不变），写工具可执行选中多语句；无选中时回退整段 SQL。
- 可选：把 `sqlPrecheck` 的 `allowed=false + reason` 映射成 CodeMirror 诊断（`@codemirror/lint`）做行内标红；提交仍以服务端为准。

## 5. 备选方案与取舍

### 5.1 路线对比

| 路线 | 组成 | 优点 | 代价/风险 |
|---|---|---|---|
| **A（推荐）** TiSQL 核心 + 自研 Vue 适配 | `@tidbcloud/tisqleditor` + 5 个 TiSQL 扩展 + CM6 peers | 开箱行号/高亮/补全/当前语句/主题；改动集中 | 依赖 0.0.x、npm 2024 停更；需锁版本与回退预案 |
| B 纯 CodeMirror 6 | `@codemirror/{lang-sql,autocomplete,lint,view,state,theme-one-dark}` | 社区活跃、许可 MIT、无 0.0.x 风险 | 当前语句解析、TiSQL 风格补全、主题需自研；工作量 +1~2 天 |
| C 官方 Vue 包装 | `@tidbcloud/tisqleditor-vue` | 代码最少 | 无 v-model/事件、doc 仅初始值、实例缓存难控；**不建议** |
| D Monaco | `monaco-editor` | 功能最强 | 体积/Worker/CSP 成本高；控制台只有单段 SQL，过重 |

### 5.2 回退策略

适配层 `SqlEditor.vue` 的 props/emit/expose 固定；若 P1 依赖评审不通过或运行期问题不可接受，切到 B 时只替换组件内部实现与依赖，`ToolInvoker`/e2e/预检均不改。

## 6. 成本

| 项 | P1（MVP） | P2 |
|---|---|---|
| 新增直接依赖 | 6 个 TiSQL/扩展包 + 8 个 CM6/lezer peer | 无（复用 P1） |
| 传递依赖 | 61 包 | 无 |
| 产物体积 | 懒加载 chunk 约 **450 kB min / 155 kB gzip**（估算） | 列级 schema 数据另计（按需加载） |
| 前端代码 | `SqlEditor.vue` ~120 行 + `ToolInvoker` 改造 ~30 行 + 方言/主题映射 | 当前语句按钮、lint、schema 懒加载 ~150 行 |
| 后端代码 | 无 | 新端点 + 缓存 + 契约/测试 |
| 工期估算 | **2 人日**（含 e2e 改造） | **2~3 人日**（BE+FE） |

## 7. 实施计划

### P0（本次，已完成）

- 调研 TiSQL 包结构/API/许可/体积/维护状态；Vite+Vue spike；输出本计划书。
- 产出：本文档 + spike 结论（`/tmp/tisql-spike` 不入库）。

### P1：MVP 替换（前端 only，1 个 PR）

1. `frontend/package.json` / `pnpm-lock.yaml`：精确固定 6 个直接依赖 + peer；锁文件由 `/workspace` 生成。
2. 新增 `frontend/src/components/SqlEditor/SqlEditor.vue`（§4.1）。
3. `ToolInvoker/index.vue`：异步组件替换 textarea；数据源方言/主题；表级 schema 补全；保留预检/写提示。
4. e2e：`helpers.ts` 增加 `fillSqlEditor(page, sql)`（聚焦 `.cm-content` → `ControlOrMeta+A` → `insertText`）；改 `05-readonly-guard`、`11-invoke-panel` 两处；保留容器 `data-testid="sql-editor"`；如需兼容旧断言，可在容器上保留 `data-testid="sql-input"`。
5. 文档：`interfaces.md §15.3` 改为「SQL 输入使用 TiSQLEditor（CodeMirror 6），lazy chunk；预检/执行契约不变」并附依赖清单与体积证据；`progress.md §7` 追加一条。
6. 验收：`pnpm verify` 全绿；`05/11` e2e 通过；手动 PG/MySQL/SQLite 三种方言高亮/补全；明暗主题；首屏 chunk 不包含编辑器（检查构建产物）。

### P2：列级补全 + 当前语句（BE+FE，1 个 PR）

1. 契约：`interfaces.md` 新增数据源 schema 端点（建议 §52，additive：权限/租户/缓存/上限/错误码/兼容性）。
2. 后端：`platform-admin` 端点复用 `adapter.inspect_metadata`，内存缓存 300s，按 `DatasourceRead` 授权，补真 PG 用例与反向（跨租户 404、缓存命中不触库）。
3. 前端：完整 `SQLConfig.schema`、列补全、执行当前/选中语句、可选 lint。
4. 验收：后端矩阵 + 前端 verify + e2e（当前语句/列补全）；大库（≥1,000 表）性能抽测。

### P3（可选，不在本计划承诺）

> 状态：格式化、执行历史、多标签（含重命名/拖拽）**已实现**；AI widget 未做。

- SQL 格式化、历史记录、多标签页、AI 改写（TiSQL AI widget **默认不启用**：会引入额外网络/隐私与依赖面）。

## 8. 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| TiSQL npm 0.0.x 停更（2024） | bug 无人修 | 精确锁版本；适配层隔离 API；必要时 vendor 官方 Vue 包装或 fork 关键扩展；保留 B 路线 |
| 依赖评审不通过（§13） | 无法接入 | 本文件作为评审材料；候选包均早于 24h；`pnpm audit`/Trivy 报告附 PR；回退 B |
| 官方 Vue 包装缺口 | 文档不同步/实例泄漏 | 不用包装，改用核心 + 自研适配（§4.1） |
| schema 过大导致补全卡顿 | 输入体验差 | P1 限表 2,000 + 截断提示；P2 按 schema/表懒加载 + 服务端缓存 |
| 首屏体积增加 | 登录/仪表盘变慢 | `defineAsyncComponent` 懒加载；构建产物检查编辑器只在独立 chunk |
| e2e 选择器失效 | 05/11 红 | 统一 `fillSqlEditor` helper；容器保留 testid；先改 e2e 再合代码 |
| CSP/样式注入 | 编辑器样式失效 | 当前部署无 CSP 限制；若未来加 CSP，需允许 `style-src 'unsafe-inline'` 或改用 nonce（CodeMirror 运行时注入样式） |
| 多语句只读工具 | 用户粘贴多语句被 400 | 编辑器提示「只读工具仅支持单条 SELECT/SHOW/EXPLAIN」；P2 支持选中单条执行 |

## 9. 验证矩阵（实施 PR 必跑）

```bash
# 前端（P1/P2）
corepack pnpm --dir frontend install --frozen-lockfile
corepack pnpm --dir frontend verify
# 构建产物：确认编辑器在独立 chunk，首屏入口不变大
grep -R "cm-editor\|codemirror" frontend/dist/assets/*.js | head

# e2e（受影响：05/11；回归 04/10/12/17/18）
CI=1 E2E_USER=admin E2E_PASSWORD=admin123 \
  pnpm --dir frontend exec playwright test \
  e2e/05-readonly-guard.spec.ts e2e/11-invoke-panel.spec.ts --project=chromium --no-deps

# P2 后端
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check --workspace --all-targets
TEST_DATABASE_URL=... cargo test -p platform-admin --test <schema-http> -- --test-threads=1
```

手动验收：PG/MySQL/SQLite 各一个数据源；关键字/表名补全；明暗主题；Tab 补全；撤销/重做；预检拒绝标红；模板载入与回放；只读工具多语句提示；浏览器控制台无错误。

## 10. 复现 spike

```bash
mkdir -p /tmp/tisql-spike && cd /tmp/tisql-spike
# package.json 依赖见 §3；src/App.vue 用 EditorCacheProvide + SQLEditor + sqlAutoCompletion
corepack pnpm install
corepack pnpm build
# 实测：dist/assets/index-*.js 517.57 kB │ gzip 173.50 kB
```

## 11. 待决策

1. 是否批准路线 A（TiSQL 核心 + 自研 Vue 适配）与 P1 依赖清单（§6）。
2. P2 的列级补全是否按「新增 `GET /datasources/{id}/schema` + 300s 缓存」推进（涉及新契约小节）。
3. 「执行选中/当前语句」是否纳入 P2（写工具收益最大；只读工具仍单条）。
4. AI widget、多标签页、SQL 格式化是否明确排除在本轮范围（本文默认排除）。
