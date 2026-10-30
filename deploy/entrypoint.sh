#!/bin/sh
# 单镜像入口：在同一容器内同时运行后端（platform-server）与 nginx，并正确转发信号。
# tini 作为 PID 1 收尸/转发，本脚本再负责把 TERM/INT 传给两个子进程。
set -eu

CONFIG="${PLATFORM_CONFIG:-/etc/platform/default.yaml}"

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
