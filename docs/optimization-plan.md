# DataAIGateway 优化方案（v1.1 之后）

> 依据产品反馈制定：**凭证方式、MCP 管理深度、UI 质量**三项不达标，且需补本地测试与 e2e。
> 制定日期 2026-10-14 · 现状基线：主树 `/workspace`（后端 9 crate / 前端 12 view）

---

## 0. 问题定性（先对齐）

| 反馈 | 现状证据 | 定性 |
|---|---|---|
| 「为什么从环境变量读，那还要平台干什么」 | `backend/crates/platform-datasource/src/credential.rs:16-29` 仅 `Env/Vault/K8s/Inline`；`:282-290` `Inline` 默认拒绝。零基础设施下唯一可用路径 = 环境变量 | **产品价值缺陷**：平台退化为"配置文件的搬运工" |
| 「MCP 管理功能太简陋」 | 全站唯一页 `frontend/src/views/mcp-tools/index.vue` 共 114 行：工具折叠列表 + 调用面板 + 时间线 | **能力缺失**：只有"能调"，没有"可治理、可运营" |
| 「UI 太丑」 | 12 个 view 合计 1424 行；`frontend/src/App.vue:18-20` 主题仅 `darkAlgorithm + colorPrimary`，无 token 层/无统一组件层 | **设计基线缺失**：AntD 默认皮肤 + 页面骨架不统一 |

---

## 1. 数据源凭证：账号密码 + 加密入库（P0，阻断产品价值）

### 1.1 目标

管理员在界面上**直接填数据库用户名/密码**即可接入，密码**加密落库**，成为平台可管理的一等资产。环境变量 / Vault / K8s 降级为**可选**方式（企业环境仍需要），不再是唯一路径。

### 1.2 后端设计

1. **新增 `CredentialRef::Encrypted`**（`crates/platform-datasource/src/credential.rs`）

   ```rust
   Encrypted {
       ciphertext: String,   // base64(AES-256-GCM(secret, key_version))
       nonce: String,        // base64，每条记录随机 12B
       key_version: u32,     // 支持主密钥轮换
   }
   ```

2. **主密钥的角色（务必与"数据源凭证"区分开）**
   - **数据源账号密码**：N 个，每个数据源一套，管理员在前端填写，**被加密后入库**
   - **主密钥**：**仅 1 个**，平台级，用于加密上述全部密码；**添加任意多个数据源都不需要更改它**
   - 类比：主密钥是保险箱的锁，数据源密码是里面的东西；一把锁可锁无数件东西
   - 主密钥**不在数据库内**，因此"数据库被拖库"不等于"业务库密码泄露"
   - 日常使用中管理员**不接触主密钥**，前端流程仍是"填主机/端口/库/用户名/密码 → 保存"

3. **新增 `LocalResolver`**，与既有 4 个 resolver 并列，由 `CompositeResolver` 分发
   - 主密钥来源（按优先级）：`PLATFORM_MASTER_KEY`（base64 32B）→ `PLATFORM_MASTER_KEY_FILE`
   - 仓库内**永不出现**主密钥；仅部署时注入
   - 主密钥**缺失时拒绝启动**，绝不降级为明文
   - 解密用 `aes-gcm`；**AAD 绑定 `datasource_id`**，防止密文被挪用到其他数据源
   - 解密结果用 `secrecy::SecretString` 承载，全程不落日志

3. **写入路径**
   - API 接收明文密码 → **立即加密** → 只落 `credential_ref.type=encrypted`
   - 响应永不回传密码；列表/详情返回 `has_password: true`，编辑时以"留空表示不修改"语义处理
   - 审计记录凭证变更事件（谁、何时、哪个数据源），**不含密文与明文**

4. **数据库迁移** `migrations/005_encrypted_credentials.sql`
   - `datasources` 增加 `credential_enc TEXT`、`key_version INT`
   - 保持 `credential_ref JSONB` 兼容，存量 `env/vault/k8s` 不受影响

5. **主密钥轮换**：新增 `platform-cli credential reencrypt --from-version N`，遍历重加密并递增 `key_version`

### 1.3 前端设计

- 数据源表单的"凭证"分区改为**默认「用户名 + 密码」**直接输入（`a-input-password`，带显示/隐藏）
- "高级"折叠里才出现 Env / Vault / K8s 引用方式
- 编辑态：密码框留空 + 提示"已设置，留空则不修改"
- 「测试连接」使用当前表单里的明文（不落库）先验证，通过后再保存

### 1.4 验收

- 建库直查 `datasources.credential_enc` 为密文，**不含明文密码**（自动化断言）
- 未配置主密钥时启动失败并给出明确错误
- 同一密码在两个数据源下产生不同密文（nonce/AAD 生效）
- 轮换主密钥后旧数据源仍可连接

---

## 2. MCP 管理能力升级（P1）

现状只有"工具列表 + 调用面板"，以下按运营视角补齐。

### 2.1 工具治理

- 按**数据源 × 工具**维度的开关（禁用某库的 `execute_query`，保留 `list_tables`）
- 每工具的覆盖配置：`max_rows` / `query_timeout_secs` / `max_bytes` / `sample_limit`
- 每工具限流（QPS / 并发）与日配额，超出返回规范错误码
- 危险工具二次确认开关（调用前要求 `confirm: true`）

### 2.2 权限矩阵（当前 RBAC 过粗）

现状只有 `admin / operator / viewer` 三个粗粒度角色。改为：

| 维度 | 说明 |
|---|---|
| 角色 → 数据源 | 可访问哪些数据源 |
| 角色 → 工具 | 可调用哪些工具（含通配） |
| 角色 → 操作 | 建源/改源/删源、看审计、改设置 |

- 落库 `role_grants` 表；前端提供矩阵编辑器
- 网关与 admin 共用同一套判定（单一来源，避免两边漂移）

### 2.3 调用面板升级（当前 `ToolInvoker` 仅 string/number/boolean）

- 完整 JSON Schema → 控件映射：`enum`→Select、`integer`+min/max→Slider、`array`→多值输入、日期格式→DatePicker、嵌套对象→分组
- `sql` 字段（`execute_query` / `sample_data`）用**代码编辑器**：语法高亮 + 只读守卫实时预检（拒绝写操作时即时标红）
- 结果表格化渲染（列名/类型/空值高亮）+ 复制/导出 CSV
- 错误分类展示：参数错误 / SQL 拒绝 / 数据源不可达 / 超时，各给处置建议

### 2.4 Catalog / Schema 浏览（当前 `SchemaBrowser` 极薄）

- 数据源 → schema → 表 → 列 的树形导航，支持搜索
- 表详情：列（类型/可空/默认值/注释）、主键、索引、外键、行数估算
- 表结构带 `sample_data` 联动预览

### 2.5 Resource / Prompt 管理（当前完全缺失）

- MCP 除 `tools` 外还有 `resources` 与 `prompts`，规格书只覆盖了 tools
- 至少支持：Resource 列表/读取（如把常用表暴露为 resource）、Prompt 模板管理
- 若确定不做，需在规格书中**显式标注不支持**并说明理由

### 2.6 调试与联调

- 保存「调用模板」，一键复现
- 生成可直接粘贴到 Claude / Cursor 的 MCP 配置片段（stdio 与 HTTP 两种）
- 从审计日志一键"回放到调用面板"

### 2.7 契约同步（必须）

改动会触碰冻结契约 `docs/interfaces.md`（§5 端点归属、§8 datasource/mcp-server 契约）。
**先更新 `interfaces.md` 并冻结 v2，再动代码**，否则并行任务会互相覆盖。

---

## 3. UI 优化（P1 基线 + P2 打磨）

### 3.1 建立设计基线（当前完全没有）

- **Design Token 层**：颜色（语义色 success/warning/danger/信息）、间距刻度、圆角、阴影层级、字号字重
- 统一注入：`a-config-provider` 的 `token` + UnoCSS theme（`uno.config.ts` 现在只有 `presetUno()`）
- 暗色模式从"能切"升级为"两套都调好的语义 token"

### 3.2 统一组件层（当前每页各写各的）

| 组件 | 作用 |
|---|---|
| `PageContainer` | 已有，补：标题/描述/操作区/返回 |
| `ProTable` | 搜索栏 + 分页 + 列设置 + 密度切换 + 空/加载/错误三态 |
| `DescriptionsCard` | 详情页统一卡片（当前 `datasource/detail.vue` 手写） |
| `StatusTag` | 状态/健康度语义色统一（现在散落各处） |
| `CodeBlock` | SQL / JSON 展示（带复制），调用面板与审计共用 |
| `ConfirmDanger` | 危险操作二次确认统一（不可逆操作已按规范要求确认） |

### 3.3 页面打磨

- **数据源表单**：236 行单页直铺 → 按「基础 / 连接 / 凭证 / 高级」**分步或分组**
- **数据源列表**：补批量操作、行内启用禁用、健康度列 + 手动刷新
- **仪表盘**：152 行 → 补时间范围切换、下钻、空数据引导
- **审计页**：补详情抽屉、时间轴视图、导出进度
- 统一：骨架屏替代 `a-spin`、空状态带"下一步动作"、错误边界与重试

### 3.4 工程补齐

- devDeps 缺 **eslint / prettier / stylelint**（规格书 §FE 要求过，实际未装）→ 补齐并接入 CI
- i18n 全覆盖：现在 `Vault` / `Kubernetes Secret` 等仍硬编码（`DataSourceForm/index.vue:54-55`）
- 响应式与可访问性：窄屏适配、键盘可达、对比度检查

---

## 4. 本地测试与 e2e（开发完成后，必做）

### 4.1 分层

| 层 | 命令 | 说明 |
|---|---|---|
| 后端静态 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` | |
| 后端单测 | `cargo test --workspace` | 基线：主树现有 156 个测试函数 |
| 前端静态 | `pnpm lint`、`vue-tsc --noEmit` | 依赖第 3.4 节补工具 |
| 前端构建 | `pnpm build` | |
| 本地集成 | `docker compose up db` + `cargo run -p platform-server -f config/default.yaml` | 契约 §6 端口 3000/3001/15020 |

### 4.2 e2e（Playwright，新建 `frontend/e2e/`）

1. **数据源全流程**：登录 → 新增数据源（**账号密码**）→ 测试连接 → 保存 → 列表出现
2. **加密断言**：直连 PG 查 `credential_enc`，断言**无明文**
3. **工具调用**：进入 MCP 页 → 选工具 → 调用 → 结果渲染 → 审计出现记录
4. **只读守卫**：输入 `DROP TABLE` → 被拒且界面明确提示
5. **权限**：`viewer` 登录 → 无"新增数据源"入口、看不到审计页
6. **端口**：`/api/v1/health`、`/metrics`(15020)、MCP(3001) 三处可达

### 4.3 真机 e2e

沙箱无外网，需在有 PostgreSQL 的环境跑一遍完整链路（登录 → 建源 → 调用 → 审计 → 指标）。**此前 be-admin 已声明其未亲自执行此步，不能以沙箱结果替代。**

---

## 5. 交付顺序与依赖

```
P0  凭证加密（第 1 节）
      └── 解锁产品基本价值；不依赖其它项，可立即开工
P1  契约 v2 冻结（第 2.7 节）
      ├── MCP 治理（第 2.1/2.2 节）
      └── UI 设计基线 + 组件层（第 3.1/3.2 节）
P2  页面打磨（第 2.3~2.6、第 3.3 节）
P2  工程补齐（第 3.4 节：lint 工具链、i18n）
P3  本地测试 + e2e（第 4 节）——每阶段完成后增量跑，不堆到最后
```

**硬约束**：同一文件只能有一个 owner。凭证改造会同时动
`platform-datasource/src/credential.rs`、`platform-storage/migrations/`、`platform-admin` handlers、`DataSourceForm/index.vue` —— 需串行或按目录切分，不可并行改同一文件。

---

## 6. 决策记录（2026-10-14）

### 已确认

| # | 决策 | 影响 |
|---|---|---|
| D1 | **凭证一律通过前端填「账号密码」添加**，加密入库 | 第 1 节为默认路径；`Env/Vault/K8s` 降为可选 |
| D2 | **`Env / Vault / K8s` 保留，但默认折叠进「高级」** | 前端表单第 1.3 节的布局确定 |
| D4 | ~~**不兼容旧协议版本**，只支持 `2026-07-28`~~ → **已由 2026-11-04 rmcp 迁移取代**：自动协商五版，本仓实测 `2025-06-18` / `2026-07-28` | 见下方「连带修订」（已按新口径执行）；不做降级、不自研 JSON-RPC |

### 连带修订（D4 触发，必须执行）

> **2026-11-04 补注**：D4 已被 rmcp 迁移取代；下列「标注为不支持」一条作废（现均可连），其余各条保留并已按多版本口径更新。

- ~~`dev-spec-v1.1.md` §0.5 角色表：**Claude / Cursor 标注为「不支持」**（其使用 2025-06-18）~~（2026-11-04 作废：现均支持）
- `dev-spec-v1.1.md` §0.1 目标措辞同步调整，避免承诺无法达成的客户端兼容性
- `docs/interfaces.md` §6.1 作为**协议版本权威说明**（已支持多版本，不再是待解问题）
- 第 2.6 节「生成客户端配置片段」需附协议版本要求说明

### 已确认（续）

| # | 决策 | 影响 |
|---|---|---|
| D3 | **`resources` 与 `prompts` 都实现** | 第 2.5 节从「待定」转为交付项；SDK 2.0 原生支持（`#[mcp_resource]` / `#[mcp_resource_template]` / `#[mcp_prompt]`），网关权限、审计、前端管理页需同步扩展 |
| D5 | **主密钥走方案 B：显式配置** | `PLATFORM_MASTER_KEY`（base64 32B）为**必填**；缺失或长度非法时**拒绝启动**并给出明确错误，绝不降级为明文、不自动生成 |
