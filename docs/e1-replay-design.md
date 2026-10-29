# E1 设计稿：审计 → 回归用例集（回放与 diff）

> 状态：**提案（待评审）**，不是冻结契约。评审通过后再落 `interfaces.md` 新小节并按 §1 开工。
> 依据：`docs/dev-plan-v4.md` §4 E1「把真实调用固化为可回放用例，改 schema/策略后出 diff」。

## 1. 问题

现在的审计只回答「发生过什么」：`audit_logs` 记了 `tool_name / params / status / result_rows / error_reason`，但没有任何东西能回答**「这次改动让哪些调用变了」**。实际后果：

- 改 schema 白名单、工具策略、脱敏或 SQL 守卫后，只能靠人工点几个工具试。
- 回归网只覆盖「我们想到的」用例；线上真实调用形态（参数组合、方言差异）没有沉淀。
- 事故复盘后无法验证「修完还会不会复现」。

E1 要补的是这条链：**从审计里挑调用 → 固化成 fixture → 重放 → 出 diff**。

## 2. 目标与非目标

### 目标（本设计覆盖）

1. 从审计日志**筛选**候选调用并固化为版本化 fixture（可人工审阅、可提交）。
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
| `tenant_id` | fixture 的租户作用域（录制时归一为占位符） |
| `tool_name` | 工具（限定名，`<target>_<tool>`） |
| `datasource_id` | 目标数据源；fixture 里替换为逻辑别名 |
| `params` | 工具入参（JSON） |
| `status` / `error_reason` | 录制时的结果，作为**初始期望** |
| `result_rows` | 录制时的行数，作为初始期望 |
| `duration_ms` / `created_at` / `user_id` | **不入 fixture**（噪声 / 个人信息） |

审计只有 `result_rows`，没有列名与内容，因此**仅凭审计录不出完整期望**。两条路：

- **A. 审计直录**：期望 = `status + error_reason 归一类 + result_rows`。零成本，但列结构变化检测不到。
- **B. 捕获时重放**：在指定「捕获环境」里重放该调用，把 `status / error_code / columns / row_count / first_row_hash` 全部写进 fixture。信息全，但需要可复现的数据集。

**建议：B 为主、A 兜底。** 审计负责**选样本**（哪些工具/参数值得固化），捕获时在受控环境重放一次补全期望；没有捕获环境时退化为 A，并在 fixture 里标 `expectations: "audit-only"`。

## 4. Fixture 格式（草案）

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

- `dataset`：fixture 依赖的数据集标识（种子脚本 / 镜像版本），不匹配时整组 `SKIP` 而不是 FAIL。
- `role`：回放用的角色（`viewer` / `operator` / `admin`），用于验证授权面。
- `stable_order`：SQL 无 `ORDER BY` 时为 `false`，此时行序不参与比对。
- `params` 原样保存（含 SQL 文本），**fixture 视为敏感文件**（见 §7）。

## 5. 回放与 diff

### 5.1 执行

`platform-cli replay run --file <fixture> --base-url <url> --token-env <VAR>`

- 走 **HTTP**（与真实调用同一条路径：鉴权 → 治理 → 工具 → 结果），不直接调库，避免「测试路径 ≠ 生产路径」。
- token 只从环境变量读，绝不进 argv。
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

输出：`PASS / FAIL / SKIP(dataset mismatch)`，以及每条失败的具体维度（`expected` vs `actual`）。退出码：`0` 全 PASS，`1` 有 FAIL，`2` 用法/环境错误。

### 5.3 报告

`--json` 输出单对象，可直接进 CI 附件；人读模式打印一表。

## 6. 落地形态（两期）

| 期 | 内容 | 出口标准 |
|---|---|---|
| **E1a** | fixture 格式 + `replay run` + 3 条只读用例（SQLite 种子）+ CI 接入 | 改坏 `allowed_schemas` 或列掩码能让对应用例变红 |
| **E1b** | `replay capture`（审计筛选 + 捕获重放）+ diff 报告 + 策略改动工作流 | 一次真实策略改动能导出「变了哪几条」 |

E1a 的 3 条用例建议：`list_tables` / `describe_table` / `execute_query`（带 `LIMIT`），覆盖「列结构 + 行数 + 首行哈希」三个维度。

## 7. 安全与边界

1. **只回放只读工具**：`BASE_TOOLS` 中除 `execute_statement` 外的全部；写工具一律 `SKIP(unsafe)`。理由：回放必须幂等，DDL/DML 不可重放。
2. **fixture 是敏感文件**：含真实 SQL 文本与参数，可能含字面量 PII。默认输出到 `fixtures/replay/`（提交前人工审阅），禁止自动提交；`--out` 可指向仓库外。
3. **不录凭证**：工具入参不含密码；`datasource` 字段只存逻辑别名，不存连接串。
4. **租户隔离不变**：回放用 fixture 里声明的租户 + 角色签发的临时令牌，跨租户用例照旧 404。
5. **不写审计噪声**：回放调用会写审计；建议用独立 token 名称（`replay`）以便筛选，或在专用环境跑。

## 8. 待决策（需 lead / 产品拍板）

1. **捕获环境**：是否维护一个固定种子的「回放库」（SQLite 文件进仓库 / PG 容器 + 种子脚本）？不维护就只能用 A 模式（只看行数）。
2. **fixture 存放**：进 git（可评审、可 blame）还是只放 CI 制品？进 git 就要接受「SQL 文本可能含业务字面量」。
3. **CI 归属**：放 `backend-ci`（新增 stage，需起服务 + 种子库）还是独立 `replay-ci`（`ifModify` 于 fixtures / 治理代码）？后者成本低但多一条流水线。
4. **失败策略**：diff 失败是**阻断合并**还是先只报告？建议 E1a 只报告，E1b 转阻断（参照 §5.3 供应链门禁的收紧路径）。

## 9. 验收（DoD）

- 3 条只读 fixture 在 CI 实跑，PASS；
- **反向**：把 `allowed_schemas` 的白名单去掉、或把某列加入掩码，对应用例必须变红（证明非恒真）；
- `replay run` 对 `dataset` 不匹配整组 SKIP，退出码 0 且在报告里显式标 SKIP；
- 文档：`docs/e1-replay-design.md`（本文件）+ 落契约后新增 `interfaces.md` §28。

## 10. 风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| fixture 数据漂移 | 假红/假绿 | `dataset` 版本绑定；不匹配即 SKIP |
| SQL 字面量泄漏 | 合规 | 人工审阅 + 默认不自动提交 + `--out` 外置 |
| 回放写审计 | 噪声 | 独立 token 名 + 报告里标注 |
| 用例腐化（长期没人看） | 失效门禁 | E1a 只报告；转阻断前先跑两周 |

