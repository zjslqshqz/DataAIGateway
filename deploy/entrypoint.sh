#!/bin/sh
# 单镜像入口：在同一容器内同时运行后端（platform-server）与 nginx，并正确转发信号。
# tini 作为 PID 1 收尸/转发，本脚本再负责把 TERM/INT 传给两个子进程。
set -eu

CONFIG="${PLATFORM_CONFIG:-/etc/platform/default.yaml}"
echo "[entrypoint] starting platform-server -f ${CONFIG}"
platform-server -f "${CONFIG}" &
BACKEND_PID=$!

echo "[entrypoint] starting nginx"
nginx -g 'daemon off;' &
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
