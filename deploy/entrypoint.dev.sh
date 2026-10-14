#!/bin/sh
# 开发镜像入口：同一容器内同时运行后端（platform-server）与 Vite dev server。
# tini 作为 PID 1 收尸/转发，本脚本再把 TERM/INT 传给两个子进程。
# 前端 HMR：把宿主 ./frontend/src 挂到 /app/frontend/src 即可（见 Dockerfile.dev 顶部）。
set -eu

CONFIG="${PLATFORM_CONFIG:-/etc/platform/default.yaml}"
echo "[entrypoint.dev] starting platform-server -f ${CONFIG}"
platform-server -f "${CONFIG}" &
BACKEND_PID=$!

echo "[entrypoint.dev] starting Vite dev server on 0.0.0.0:5173"
# --host 0.0.0.0 让 dev server 可被容器外访问；--strictPort 端口被占则直接失败，便于排查。
cd /app/frontend
pnpm dev --host 0.0.0.0 --port 5173 --strictPort &
VITE_PID=$!

shutdown() {
  kill -TERM "${BACKEND_PID}" 2>/dev/null || true
  kill -TERM "${VITE_PID}" 2>/dev/null || true
}
trap shutdown TERM INT

# 任一进程退出，则整体退出并终止另一个。
while kill -0 "${BACKEND_PID}" 2>/dev/null && kill -0 "${VITE_PID}" 2>/dev/null; do
  sleep 1
done

echo "[entrypoint.dev] a child process exited; shutting down"
shutdown
wait 2>/dev/null || true
