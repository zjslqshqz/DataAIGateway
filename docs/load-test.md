# MCP 并发压测（本地手册，不进 CI）

> 目的：验证 MCP 3001 传输在并发下的正确性与吞吐，并作为「并发回归」的本地用例。
> **不进 CI**：需要 Docker、独立 PostgreSQL 与较长耗时；只在本地/发布前手工执行。
> 最近一次执行：2026-11-04（发现并修复 tracing-subscriber 并发 panic，见 `progress.md` §7 #66）。

## 1. 测什么

| 维度 | 用例 | 通过标准 |
|---|---|---|
| 难度递增 | `generate_series` 1 → 2000 万，固定并发 8 | 全部 2xx；服务端 `duration_ms` 随 N 单调上升；无 panic |
| 并发扫描 | 固定查询（500 万），并发 1/8/32/64 | 8 并发内近线性；饱和后延迟上升但**不报错** |
| 稳定性 | `SELECT 1`，2000~5000 请求，并发 32/64 | **0 panic、0 超时、0 5xx**（关键项） |

## 2. 环境（Docker）

```bash
# 1) 元数据库 + 目标库
docker network create daig-perf
docker run -d --name perf-meta --network daig-perf -p 15432:5432 \
  -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=platform_test postgres:16-alpine
docker run -d --name perf-target --network daig-perf -p 15433:5432 \
  -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=target_test postgres:16-alpine

# 2) 编译（宿主机需 Rust 1.94；也可在含 build-essential/libssl-dev 的容器里跑）
cd backend && cargo build -p platform-server -p platform-cli && cd ..

# 迁移 + 种子数据源（credential 走 env，避免明文）
export DATABASE_URL=postgres://postgres:postgres@127.0.0.1:15432/platform_test
./backend/target/debug/platform-cli db migrate --database-url "$DATABASE_URL"
docker exec perf-meta psql -U postgres -d platform_test -c \
  "INSERT INTO datasources (id,tenant_id,name,db_type,host,port,database,username,credential_ref,pool_config,readonly,allowed_schemas,status) VALUES ('perf','default','perf-target','postgres','127.0.0.1',15433,'target_test','postgres','{\"type\":\"env\",\"var\":\"PERF_DB_PASSWORD\"}'::jsonb,'{\"max_connections\":20}'::jsonb,true,'[\"public\"]'::jsonb,'enabled');"

# 3) 压测专用配置：抬高限流、放宽语句超时（否则先撞 429/超时）
mkdir -p backend/target/perf
sed -e 's/global_qps: 100/global_qps: 100000/' \
    -e 's/per_datasource_qps: 20/per_datasource_qps: 100000/' \
    -e 's|127.0.0.1:15020|0.0.0.0:15020|' \
    -e 's/query_timeout_secs: 15/query_timeout_secs: 30/' \
    config/default.yaml > backend/target/perf/default.yaml

# 4) 启动（宿主机；role=all，debug 构建足够，release 更接近生产）
export DATABASE_URL=postgres://postgres:postgres@127.0.0.1:15432/platform_test
export PLATFORM_JWT_SECRET=test-secret-for-perf
export PLATFORM_MASTER_KEY="$(printf '0123456789abcdef0123456789abcdef' | base64)"
export PERF_DB_PASSWORD=postgres PLATFORM_SKIP_MIGRATE=1 PLATFORM_BOOTSTRAP_ADMIN_PASSWORD=perf-admin-pass
./backend/target/debug/platform-server -f backend/target/perf/default.yaml &
```

取 JWT：

```bash
curl -s -X POST http://127.0.0.1:3000/api/v1/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"username":"admin","password":"perf-admin-pass"}' | sed -n 's/.*"token":"\([^"]*\)".*/\1/p' > /tmp/perf_jwt.txt
```

## 3. 压测脚本（Node ≥ 18，内置 fetch）

```js
// load.js —— node load.js   （环境变量：SQL / TOTAL / CONC）
const fs = require('fs');
const TOKEN = fs.readFileSync('/tmp/perf_jwt.txt','utf8').trim();
const URL = 'http://127.0.0.1:3001/mcp';
const TOOL = 'perf_execute_query';
const SQL = process.env.SQL || 'SELECT 1';
const TOTAL = Number(process.env.TOTAL || 400);
const CONC = Number(process.env.CONC || 16);

async function one() {
  const t0 = Date.now();
  const ac = new AbortController();
  const timer = setTimeout(() => ac.abort(), 20000);
  try {
    const res = await fetch(URL, {
      method: 'POST', signal: ac.signal,
      headers: {
        'Authorization': 'Bearer ' + TOKEN,
        'Accept': 'application/json, text/event-stream',
        'Mcp-Method': 'tools/call',
        'Mcp-Name': TOOL,
        'Content-Type': 'application/json',
      },
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
        name: TOOL, arguments: { sql: SQL },
        _meta: { 'io.modelcontextprotocol/protocolVersion': '2026-07-28',
                 'io.modelcontextprotocol/clientCapabilities': {} },
      }}),
    });
    const text = await res.text();
    let p = null;
    for (const line of text.split('\n')) if (line.startsWith('data: ')) { try { p = JSON.parse(line.slice(6)); } catch {} }
    const ok = !!(p && p.result && !p.result.isError);
    return { ms: Date.now()-t0, ok };
  } catch (e) { return { ms: Date.now()-t0, ok: false, err: String(e.name) }; }
  finally { clearTimeout(timer); }
}

(async () => {
  const t0 = Date.now(); const out = []; let n = 0;
  async function worker() { while (true) { const i = n++; if (i >= TOTAL) return; out.push(await one()); } }
  await Promise.all(Array.from({ length: CONC }, worker));
  const lat = out.map(x => x.ms).sort((a,b) => a-b);
  const ok = out.filter(x => x.ok).length;
  console.log(`sql=${SQL} conc=${CONC} total=${out.length} ok=${ok} fail=${out.length-ok} ` +
              `p50=${lat[Math.floor(lat.length/2)]} p99=${lat[Math.floor(lat.length*0.99)]} max=${lat.at(-1)}`);
})();
```

## 4. 跑法

```bash
# 难度递增（执行时间递增）
for n in 1 200000 1000000 5000000 20000000 50000000; do
  SQL="SELECT count(*) FROM generate_series(1, $n)" TOTAL=40 CONC=8 node load.js
done

# 并发扫描（固定 500 万）
for c in 1 8 32 64; do
  SQL='SELECT count(*) FROM generate_series(1, 5000000)' TOTAL=24 CONC=$c node load.js
done

# 稳定性（关键）：0 panic / 0 超时
TOTAL=2000 CONC=32 node load.js
TOTAL=5000 CONC=64 node load.js
docker logs perf-app 2>&1 | grep -c panicked   # 必须为 0
```

## 5. 基线（2026-11-04，16 vCPU / 32 GiB，debug 构建）

| 场景 | 结果 |
|---|---|
| 难度递增（并发 8） | p50：5 ms → 25 ms → 88 ms → 448 ms → 1.63 s → 4.00 s（N=1 → 5000 万），40/40 成功 |
| 500 万查询扫描 | 并发 1/8/32/64：2.3 / 15.4 / 15.5 / 16.7 req/s，0 失败（瓶颈在目标 PG 的 CPU） |
| `SELECT 1` 2000 @ 32 | p50 12 ms / p99 115 ms，2000/2000 成功，**0 panic** |
| `SELECT 1` 5000 @ 64 | p50 24 ms / p99 102 ms，5000/5000 成功，**0 panic**（≈2.2k req/s） |
| 500 万查询 200 @ 16 | p50 733 ms / p99 1.11 s，200/200 成功，**0 panic** |

> 修复前对照：2000 @ 32 有 **8 次 panic / 8 条请求挂死**（`tracing-subscriber` 0.3.23 的 `clone_span` 并发回归，tokio-rs/tracing#3567）。现依赖 pin 在 `=0.3.20`；上游修复后可解除。

## 6. 清理

```bash
kill %1                       # 停掉本地 platform-server（或 Ctrl-C）
docker rm -f perf-meta perf-target
docker network rm daig-perf
rm -rf backend/target/perf
```

> 注意：压测配置把限流抬到 100k。生产默认 `global_qps=100` / `per_datasource_qps=20`，高并发会先返回 429——这是预期行为，不要据此判断故障。