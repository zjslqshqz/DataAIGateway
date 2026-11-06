#!/bin/sh
# 单镜像入口：在同一容器内同时运行后端（platform-server）与 nginx，并正确转发信号。
# tini 作为 PID 1 收尸/转发，本脚本再负责把 TERM/INT 传给两个子进程。
set -eu

CONFIG="${PLATFORM_CONFIG:-/etc/platform/default.yaml}"

# 启动前检查（interfaces §19.2 / §31）：等数据库可达，并打印 schema 状态。
# 这里**不执行迁移**——迁移由 platform-server 启动时做（或 k8s 迁移 Job），
# 避免 entrypoint 与服务器重复迁移。固定 2s 间隔、最多 30 次（60s），超时退出，
# 让 compose / k8s 重启策略接管，而不是无限等待。
preflight() {
  if [ -z "${DATABASE_URL:-}" ]; then
    echo "[entrypoint] preflight: DATABASE_URL is not set; skipping the database wait"
    return 0
  fi

  attempts=30
  i=1
  while [ "$i" -le "$attempts" ]; do
    set +e
    out=$(platform-cli db status --json 2>&1)
    code=$?
    set -e

    if [ "$code" -eq 0 ]; then
      echo "[entrypoint] preflight: database reachable; schema matches this build"
      return 0
    fi
    if [ "$code" -eq 2 ]; then
      echo "[entrypoint] preflight: database reachable; schema drift: ${out}"
      echo "[entrypoint] preflight: pending migrations will be applied by platform-server"
      return 0
    fi

    if [ "$i" -eq "$attempts" ]; then
      echo "[entrypoint] preflight: database unreachable after $((attempts * 2))s; last error: ${out}" >&2
      return 1
    fi
    echo "[entrypoint] preflight: waiting for database (${i}/${attempts})"
    i=$((i + 1))
    sleep 2
  done
}

preflight

# P2b（interfaces §35 / §7）：同一镜像按角色起。
# data 角色只跑 platform-server（MCP + 探针 + 指标），不需要 nginx，也不需要 8080；
# 直接 exec 让 tini 继续做 PID 1 的信号转发。
if [ "${PLATFORM_RUNTIME_ROLE:-all}" = "data" ]; then
  echo "[entrypoint] role=data → platform-server only (no nginx)"
  exec platform-server -f "${CONFIG}"
fi

echo "[entrypoint] starting platform-server -f ${CONFIG}"
platform-server -f "${CONFIG}" &
BACKEND_PID=$!

echo "[entrypoint] starting nginx"
# 非 root 运行：nginx 的 pid 与临时目录都落在 /tmp（见 nginx.allinone.conf）。
# pid 是 main context 指令，只能通过 -g 传入（Dockerfile 已从发行版 nginx.conf 删除 pid）。
mkdir -p /tmp/nginx
nginx -g 'daemon off; pid /tmp/nginx.pid;' &
NGINX_PID=$!

shutdown() {
  kill -TERM "${BACKEND_PID}" 2>/dev/null || true
  kill -TERM "${NGINX_PID}" 2>/dev/null || true
}
trap shutdown TERM INT

# 任一进程退出，则整体退出并终止另一个。
while kill -0 "${BACKEND_PID}" 2>/dev/null && kill -0 "${NGINX_PID}" 2>/dev/null; do
  sleep 1
done

echo "[entrypoint] a child process exited; shutting down"
shutdown
wait 2>/dev/null || true
