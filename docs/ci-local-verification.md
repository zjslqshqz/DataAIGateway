# 本地 CI 验证记录（云 CI 停用期）

> 生效：2026-11-09 · 状态：**云 CI 停用中**（CNB 配额耗尽）
> 配置：`.cnb.yml` 的 `main.pull_request` 整段已注释；`pull_request.merged`（自动打 tag）与 `$.tag_push`（镜像发布）保持不变。
> 关联：`docs/team-collaboration.md §10.5`、`docs/ci-playbook.md §3.1`、`docs/progress.md §7 #101`。

## 1. 背景与范围

- **停用原因**：CNB 构建配额耗尽，PR 阶段不再消耗云 CI。
- **停用范围**：仅 `main.pull_request` 的 9 条校验流水线（backend / release / frontend / docs / cnb-config / security / coverage / image-build / e2e）。
- **不变范围**：`pull_request.merged` 自动打 tag、`$.tag_push` 多架构镜像发布、`web_trigger_release` 发布按钮。
- **替代方式**：PR 作者在本地按 §2 执行对应变更类型的验证，把「真实命令 + 输出摘要」写进 PR body 的「验证」小节；本文件记录停用期的流程与已执行记录。

## 2. 本地替代流程

按变更类型执行；重型任务（全量编译 / 真 PG / e2e / 镜像）**同时最多 1 个**，与其它重型串行（§9）。

| 原 CI 作业 | 本地命令（在仓库根执行） |
|---|---|
| `cnb-config-ci` | `docker run --rm -v "$PWD":/work:ro -w /work debian:trixie-slim@sha256:62bd423aeee912639ca8ee681c2b762cb3e25137e0a92b20be455898a9f034ad bash -c 'apt-get update -qq && apt-get install -y -qq --no-install-recommends python3-yaml && python3 ...'`（解析 YAML + 对所有 `script` 执行 `bash -n`）；`sh -n deploy/ci/*.sh` |
| `docs-ci` | 冲突标记检查（命令见下方代码块，无输出为通过）+ `test -f` 检查关键文档 |
| Docker / deploy | `JWT_SECRET=... MASTER_KEY=... docker compose -f docker-compose.yml config`；dev 清单同理 |
| `backend-ci` | `cargo fmt --all --check` + `cargo clippy --workspace --all-targets -- -D warnings` + `cargo check --workspace --all-targets` + `cargo test --workspace` |
| DB / storage / admin | 上述 + `TEST_DATABASE_URL=... cargo test -p platform-storage --test repos -- --test-threads=1`（真 PG16，确认未静默 skip） |
| `frontend-ci` | `corepack pnpm --dir frontend verify` |
| `e2e-ci` | 起本地真实栈后 `E2E_BASE_URL=... pnpm --dir frontend e2e`（受影响 spec） |
| `security-ci` / `coverage-ci` / `image-build-ci` | 按 `.cnb.yml` 对应 stage 的命令本地执行；镜像类只在本机 Docker 构建，不推送制品库 |

```bash
# docs-ci 冲突标记检查：无输出即通过
grep -rnE '^(<<<<<<<|=======$|>>>>>>>)' docs README.md
```

> 本机缺少工具链时，按 `CODEBUDDY.md §3` 用 Docker 镜像内编译验证；**不得用未按当前源码重编的 `target/` 下结论**。未执行项必须在 PR body 明确列出，不能用「应该没问题」代替。

### 2.1 一键全量脚本

`deploy/ci/local-all.sh` 按 §2 顺序串行执行：backend → compose config → db-tests → frontend → e2e → security → coverage → image；日志落在 `.ci-local/<UTC>/<step>.log`。

```bash
# 全量
./deploy/ci/local-all.sh

# 只看步骤 / 跳过重型项
./deploy/ci/local-all.sh --dry-run
./deploy/ci/local-all.sh --skip-e2e --skip-image
```

- **要求**：宿主 `cargo` / `rustup` / `pnpm` / `docker`（含 buildx）；e2e 需 **5432 / 3306 / 3000 / 5173** 空闲（`local-all` 会起 PG16 + MySQL 8.0，并 seed `mdb_a`/`mdb_b` 供 `26-sql-completion-db.spec.ts` 使用；镜像可用 `E2E_MYSQL_IMAGE` 覆盖）。
- **跳过项**：`--skip-db` / `--skip-e2e` / `--skip-security` / `--skip-coverage` / `--skip-image`。
- **口径**：coverage 与云 CI 一样**非阻断**；security 覆盖 `cargo audit` + `trivy fs`，K8s helm / kubeconform / promtool 仍按 `.cnb.yml` 手工执行；e2e 结束自动清理 PG / MySQL 容器与后端进程。
- **未覆盖**：真集群运行时（§7 #64）、tag 发布链路、平台 check 状态。

## 3. 本次记录（2026-11-09，PR：CI 降载 + 开发流程更新）

变更范围：`.cnb.yml`（注释 PR 流水线）、`docs/**`、`CODEBUDDY.md`。按原 `ifModify`，本次只会触发 `docs-ci` 与 `cnb-config-ci`；以下为这两项及部署配置的本地等价执行结果。

```text
$ docker run ... debian:trixie-slim ... python3-yaml
cnb.yml OK: main.pull_request absent, tag_push present, 14 stage scripts parsed
$ sh -n deploy/ci/*.sh
deploy/ci shell syntax OK: 4 scripts

$ docs sanity（冲突标记 + 关键文档存在）
docs sanity OK
$ git diff --check
git diff --check OK

$ JWT_SECRET=ci-only-not-a-real-secret MASTER_KEY=<base64-32B> docker compose -f docker-compose.yml config
docker-compose.yml config OK
$ JWT_SECRET=ci-only-not-a-real-secret MASTER_KEY=<base64-32B> docker compose -f docker-compose.dev.yml config
docker-compose.dev.yml config OK
```

**首跑失败 → 根因 → 复跑绿**：首次 `docker compose config` 报 `required variable JWT_SECRET / MASTER_KEY is missing a value`。根因是仓库不含 `.env`，compose 的必填变量未注入；按 `.env.example` 用测试占位值重跑，两份清单均通过。占位值仅用于本地语法校验，不写入仓库。

**未执行**：`cargo` / 前端 / e2e / 镜像 / 真 PG。原因：本次未改代码，原 `ifModify` 不会触发这些作业；且本地无 Rust 工具链。代码类 PR 在停用期仍须按 §2 全量执行。

## 4. 恢复云 CI

1. 取消 `.cnb.yml` 中 `main.pull_request` 整段每行开头的 `# `（保留原缩进），删除停用说明块；
2. 回改 `docs/team-collaboration.md §10.5`、`docs/ci-playbook.md §3.1`、`docs/progress.md §7 #101` 的状态；
3. 本地执行 `cnb-config-ci` 等价校验（YAML + `bash -n`）后再推送；
4. 用一个普通代码 PR 确认流水线恢复，再删除本文件或标注「已恢复」。

## 5. 约束

- 停用期间 **PR 不得以「CI 会跑」为由省略本地验证**；PR body 的「验证」小节是唯一可审证据。
- **先全绿、再开 PR**：本地矩阵未全绿不得创建 PR；PR 创建并确认 `mergeable` 后由提交方**自动合并**，不再等待额外确认。
- 阻断 / 过滤 / 校验类改动仍必须有「去掉改动就变红」的反向用例；DB / 租户 / 凭证类用例仍走真 PG16。
- 本地执行失败时先修根因再重跑，并在 PR body 记录「首跑失败 → 根因 → 修复 → 复跑绿」。
- 等待固定 30s，且有上限次数与超时退出（§14.1 #16）。
