# E1 设计稿：审计 → 回归用例集（回放与 diff）

> 状态：**决策已定（2026-10-29）并已交付**——§8 的 4 个待决策项已定稿；结论已落成 `interfaces.md §28`（E1a，2026-10-29）与 §28.8（E1b），实现在 `platform-cli replay`（§7 #42/#43）并接入 `backend-ci` 的 `replay` stage。
> 依据：`docs/dev-plan-v4.md` §4 E1「把真实调用固化为可回放用例，改 schema/策略后出 diff」。

## 1. 问题

现在的审计只回答「发生过什么」：`audit_logs` 记了 `tool_name / params / status / result_rows / error_reason`，但没有任何东西能回答**「这次改动让哪些调用变了」**。实际后果：

- 改 schema 白名单、工具策略、脱敏或 SQL 守卫后，只能靠人工点几个工具试。
- 回归网只覆盖「我们想到的」用例；线上真实调用形态（参数组合、方言差异）没有沉淀。
- 事故复盘后无法验证「修完还会不会复现」。

E1 要补的是这条链：**从审计里挑调用 → 固化成 fixture → 重放 → 出 diff**。

## 2. 目标与非目标

### 目标

1. 从审计日志**筛选**候选调用并固化为版本化 fixture（可人工审阅、可提交、可 blame）。
2. 用**当前构建**重放 fixture，逐条给出 `PASS / FAIL / SKIP`，输出机器可读摘要。
3. diff 只比**与业务语义相关**的维度，忽略耗时等噪声。
4. 只回放**只读工具**；写工具不进入回放（见 §7）。

### 非目标

- 不做流量录制/回放（不抓包、不代理）。
- 不比对结果集**内容**（只比对行数、列名、首行哈希）。
- 不做跨版本兼容性矩阵（只回答「当前构建 vs 当前数据」）。
- 不替代现有 `db-tests` / e2e；它补的是**真实形态**这一层。

## 3. 数据来源：审计日志

`audit_logs`（migration 001 + 011）可用字段：

| 字段 | 用途 |
|---|---|
| `tenant_id` | fixture 的租户作用域 |
| `tool_name` | 工具（限定名，`<target>_<tool>`） |
| `datasource_id` | 目标数据源；fixture 里替换为逻辑别名 |
| `params` | 工具入参（JSON） |
| `status` / `error_reason` | 录制时的结果，作为**初始期望** |
| `result_rows` | 录制时的行数，作为初始期望 |
| `duration_ms` / `created_at` / `user_id` | **不入 fixture**（噪声 / 个人信息） |

审计只有 `result_rows`，没有列名与内容，因此**仅凭审计录不出完整期望**。两条路：

- **A. 审计直录**：期望 = `status + error_code 归一类 + result_rows`。零成本，但列结构变化检测不到。
- **B. 捕获时重放**：在指定「捕获环境」里重放该调用，把 `status / error_code / columns / row_count / first_row_hash` 全部写进 fixture。信息全，但需要可复现的数据集。

**结论：B 为主、A 兜底**（§8 决策 1 给出捕获环境的落地形态）。

## 4. Fixture 格式

一个文件一组用例，JSON，人可读、可 diff：

```json
{
  "version": 1,
  "dataset": "sqlite-seed-v1",
  "tenant": "default",
  "role": "viewer",
  "cases": [
    {
      "id": "orders-list-tables",
      "tool": "demo_sqlite_list_tables",
      "datasource": "demo_sqlite",
      "params": {},
      "expectations": {
        "mode": "captured",
        "status": "ok",
        "error_code": null,
        "columns": ["name", "type"],
        "row_count": 3,
        "first_row_hash": "sha256:7f3a...",
        "stable_order": true
      }
    }
  ]
}
```

约定：

- `dataset`：fixture 依赖的种子标识，取值必须出现在 `fixtures/replay/datasets.json` 里；**不匹配 ⇒ 环境错误（exit 2），不是 SKIP**——同一仓库里的 fixture 与种子生成器版本不一致，本身就是要修的错。
- `datasource`：**逻辑别名**，必须同时出现在 `datasets.json` 的 `datasources` 白名单与目标环境的注册表里；未登记的别名一律拒跑（§8 决策 2）。
- `role`：回放时登录用的角色，必须与 `datasets.json` 声明的可用角色一致；登录返回的角色与之不符 ⇒ exit 2。
- `stable_order`：捕获时自动推导——SQL 含 `ORDER BY`、或工具为 `list_tables` / `describe_table` ⇒ `true`；其余 ⇒ `false`（此时首行哈希按**排序后**首行计算）。
- `params` 原样保存（含 SQL 文本）。

## 5. 回放与 diff

### 5.1 执行

```bash
platform-cli replay seed --out <dir>                       # 生成确定性种子库（§8 决策 1）
platform-cli replay run --file <fixture> --base-url <url>  # 回放
```

- 走 **HTTP**（与真实调用同一条路径：鉴权 → 治理 → 工具 → 结果），不直接调库，避免「测试路径 ≠ 生产路径」。
- 凭证只从环境变量读（`PLATFORM_REPLAY_USERNAME` / `PLATFORM_REPLAY_PASSWORD`），**绝不进 argv**；登录拿到令牌后只在内存里用，不落盘、不打印。
- 串行执行（`--parallel` 预留但默认 1）：回放要可复现，并发会引入顺序噪声。

### 5.2 diff 维度

| 维度 | 参与比对 | 说明 |
|---|---|---|
| `status` | ✅ | `ok` / `error` / `denied` |
| `error_code` | ✅ | 平台错误码，不比 message 文本 |
| `columns` | ✅ | 归一到小写后按集合比较（列序变化不算回归） |
| `row_count` | ✅ | 精确相等；`truncated=true` 的用例只比「是否仍截断」 |
| `first_row_hash` | ✅ | 首行 JSON 的 sha256；`stable_order=false` 时取**排序后**首行 |
| `duration_ms` | ❌ | 环境相关，进报告的参考列，不参与判定 |
| `error_reason` 文本 | ❌ | 只用于人读；判定看 `error_code` |

判定与退出码（**没有「静默跳过」这条路**）：

| 情况 | 结果 | 退出码 |
|---|---|---|
| 全部 PASS | PASS | `0` |
| 任一 FAIL | FAIL（逐条列出 expected vs actual） | `1` |
| fixture 含写工具 | `SKIP(unsafe)` + 警告；**全组都 SKIP 视为用法错误** | `2` |
| `dataset` 未知 / 与种子生成器版本不符 | 环境错误 | `2` |
| `datasource` 别名未登记 / 环境里不存在 | 环境错误 | `2` |
| 登录失败 / 角色不符 / 参数非法 | 用法或环境错误 | `2` |

### 5.3 报告

`--json` 输出单对象，可直接进 CI 附件；人读模式打印一表。

## 6. 落地形态（两期）

| 期 | 内容 | 出口标准 |
|---|---|---|
| **E1a** | `replay seed` + `replay run` + 3 条只读用例 + `backend-ci` 新 stage（阻断） | 改坏 `allowed_schemas` 或加一列掩码能让对应用例变红 |
| **E1b** | `replay capture`（审计筛选 + 捕获重放）+ diff 报告 + 策略改动工作流 | 一次真实策略改动能导出「变了哪几条」 |

E1a 的 3 条用例：`list_tables` / `describe_table` / `execute_query`（带 `LIMIT` 与 `ORDER BY`），覆盖「列结构 + 行数 + 首行哈希」三个维度。

## 7. 安全与边界

1. **只回放只读工具**：`BASE_TOOLS` 中除 `execute_statement` 外的全部；写工具一律 `SKIP(unsafe)` 并计入退出码。理由：回放必须幂等，DDL/DML 不可重放。
2. **结构性防泄漏（代替「靠人审」）**：`replay run` / `replay capture` 只接受 `datasets.json` 里登记过的 `datasource` 别名，而该白名单在生产里**只会有种子库别名**。于是「capture 到生产数据源的 SQL 进了仓库」这条路被配置堵死，而不是靠纪律。
3. **不录凭证**：工具入参不含密码；`datasource` 字段只存逻辑别名，不存连接串；连接串只出现在环境变量里。
4. **租户隔离不变**：回放用 fixture 声明的租户 + 角色登录，跨租户用例照旧 404。
5. **不写审计噪声**：回放调用会写审计；用独立账号（如 `replay`）登录以便筛选，报告里标注。

## 8. 决策记录（2026-10-29 定稿）

### 决策 1 — 捕获环境：**运行时生成 SQLite 种子库**（不提交二进制、不用 PG 容器）

`platform-cli replay seed` 用 sqlx 的 sqlite 驱动建出固定表 + 固定行（无时间戳、无随机值），dataset 版本号写在代码里（`sqlite-seed-v1`）。CI 与本地都从同一份代码生成，因此「数据集」是可重建的，不是需要保真的二进制。

- 选它因为：① 零外部依赖（不占端口、不需要 Docker），回放可以只在 `backend-ci` 里跑；② 种子内容是可 review 的代码，而不是 100KB 不可 diff 的 blob；③ sqlite 已是受支持方言（`db_type=sqlite`），工具链现成。
- 弃用 **PG 容器 + 种子脚本**：多一个容器（起停 + 端口），`db-tests` 已经占着 5432 并显式清理；也弃用 **提交 .sqlite 文件**：二进制不可评审，且与生成器漂移后无人察觉。
- 代价：种子生成器改动会改变结果 ⇒ 必须 bump `dataset` 版本并同步 fixture，否则 exit 2（这是**有意**的红，不是噪声）。

### 决策 2 — fixture 存放：**进 git（`fixtures/replay/`），用白名单代替人工审阅**

- 选它因为：diff 是这项能力的产物，只有进 git 才能被 review / blame / 在 PR 里看到「这次改动让哪条用例变了」；只放 CI 制品等于没人看。
- 泄漏风险用**配置**消除（§7.2）：fixture 的 `datasource` 必须是 `fixtures/replay/datasets.json` 里登记的别名，生产数据源不会出现在里面，因此捕获不到、也就提交不了生产 SQL。
- 配套：`fixtures/replay/datasets.json` 是唯一登记处（dataset 版本 → 种子生成器、允许的 datasource 别名、允许的角色）；新增数据集必须改这个文件，天然进 review。

### 决策 3 — CI 归属：**`backend-ci` 新增 `replay` stage**（不新建 job）

- 现状：`backend-ci` 的 `db-tests` stage 已经在同一作业里起 PG16（`platform_test`）并跑 `platform-cli`/服务端二进制；`image` 复用 `$BACKEND_CACHE_IMAGE`，没有新的缓存镜像成本。
- 选它因为：① 增量成本只有「再起一个 PG 容器 + 起服务 + 3 次调用」，量级 ~1 分钟；② 语义上它属于后端正确性门禁（验证治理行为），与 `db-tests` 同源；③ 独立 `replay-ci` 要重新做 cache image + hydrate，冷节点 2–4 分钟，按 `team-collaboration §9` 的资源预算不划算。
- 配套：`ifModify` 增加 `fixtures/**`（否则只改 fixture 的 PR 不会触发）；stage `timeout: 6m`；PG 探测沿用 `db-tests` 的「`pg_isready -h 127.0.0.1` 后再 `select 1`」双段口径。

### 决策 4 — 失败策略：**E1a 即阻断**，且不设「只报告」模式

- 选它因为：这套用例只有 3 条、跑在确定性种子上、只走只读工具——不确定性已经被设计掉了；此时「先只报告」只会养成不看报告的习惯，门禁会烂掉（本仓库已有 `--test-threads=1` 这类「用规避换绿灯」的先例，不该再复制）。
- 防误红的三个硬约束：① dataset 不符 / 别名未登记 ⇒ exit 2 并**明确报「环境未就绪」**，不与业务回归混为一谈；② 首行哈希在 `stable_order=false` 时按排序后计算，消除行序噪声；③ 3 条用例全部使用带 `ORDER BY` / 固定结构的查询，不允许出现「靠数据库默认顺序」的断言。
- 保留的退路：若上线两周内出现环境类误红，改动只有「把 stage 的退出码映射从阻断改为告警」一处，且必须在 PR 里写明原因（同时把误红根因写进 §10）。

### 决策带来的契约影响（实现前要落 `interfaces.md §28`）

1. 新 CLI 子命令组 `replay {seed, run}` 与退出码表（§5.2）。
2. `fixtures/replay/datasets.json` 的 schema（`datasets[].id / generator / datasources[] / roles[]`）。
3. fixture JSON schema（§4）与 `stable_order` 推导规则。
4. `backend-ci` 新增 `replay` stage 与 `ifModify: fixtures/**` 的 CI 契约。

## 9. 验收（DoD）

- 3 条只读 fixture 在 CI 实跑，PASS；`replay run` 退出码 0。
- **反向**（证明非恒真）：把 `allowed_schemas` 白名单去掉、或把某列加入掩码 ⇒ 对应用例 FAIL、退出码 1。
- **反向**（证明门禁不被空转）：`datasets.json` 里去掉该 datasource 别名 ⇒ 退出码 2 且不发出任何调用；`dataset` 改成未登记值 ⇒ 同样 2。
- **反向**（证明写工具不可回放）：fixture 里塞一条 `execute_statement` ⇒ `SKIP(unsafe)` 且整组退出码 2。
- 文档：`docs/e1-replay-design.md`（本文件）+ 落契约后 `interfaces.md §28`。

## 10. 风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| 种子生成器改动未 bump dataset | 全组 exit 2 | 有意设计：报「环境未就绪」，逼同步 fixture |
| fixture 腐化（长期没人看） | 失效门禁 | 阻断 + 3 条用例量级小；diff 在 PR 里可见 |
| `backend-ci` 变长 | PR 反馈慢 | stage 复用缓存镜像，增量 ~1 分钟；timeout 6m |
| 回放写审计 | 噪声 | 独立账号 `replay` 登录 + 报告标注 |
| SQL 字面量泄漏 | 合规 | `datasets.json` 白名单（§7.2）+ 只对种子库捕获 |
