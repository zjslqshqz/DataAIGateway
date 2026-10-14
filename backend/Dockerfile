# OPS-01: platform-server 生产镜像（多阶段构建）
# 构建上下文 = backend/（见 docker-compose.yml: build: ./backend）
# 说明：仓库根目录的 config/ 不在 backend/ 构建上下文内，故不 COPY 进镜像；
#       运行期由 compose 卷 ./config:/etc/platform 提供配置（见 OPS-03）。
FROM rust:1.94-slim AS builder
WORKDIR /app
COPY . .
RUN cargo build --release --bin platform-server

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /app/target/release/platform-server /usr/local/bin/platform-server
# 3000 管理 API（/api/v1/*）· 3001 MCP Streamable HTTP（/mcp）· 15020 Prometheus 指标
EXPOSE 3000 3001 15020
ENTRYPOINT ["platform-server", "-f", "/etc/platform/default.yaml"]
