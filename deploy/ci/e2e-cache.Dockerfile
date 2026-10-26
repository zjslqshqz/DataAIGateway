# 跨节点 CI 缓存镜像（供 .cnb.yml 的 e2e-ci 通过 `docker:cache` 复用）。
#
# 目的：e2e-ci 是 PR CI 最长作业（~5m56s），每次冷节点重来：
#   - toolchain 阶段 apt+rustup 44s（零缓存）；
#   - e2e 阶段：postgres 重拉 + cargo 全量冷编 417 crate(1m35s) + pnpm 装 ~490 包
#     + `playwright install --with-deps chromium`(apt ~200 行) + 用例 1.2m。
#   本镜像把「Rust 工具链 + 原生/浏览器系统依赖 + 已装依赖(node_modules) + Chromium
#   + 预热后端 target」一次固化，CI 里只留「本仓 crate 重编 + 跑用例」。
#
# 关键一致性（否则后端产物指纹全不匹配、缓存白做）——与 `backend-cache.Dockerfile` 对齐：
#   · RUSTUP_HOME=/usr/local/rustup、CARGO_HOME=/usr/local/cargo（**标准路径**，
#     非 rustup 默认的 $HOME/.cargo）；
#   · CARGO_INCREMENTAL=0；
#   · target-dir=/workspace/backend/target（与 CI 编译路径一致）。
#
# 版本键 = sha1(本文件 + versionBy + buildArgs + target + arch)，versionBy 见 .cnb.yml
#   （backend/Cargo.lock + frontend/pnpm-lock.yaml）：只有这两把锁变化才重建镜像。
FROM node:20-bookworm@sha256:8f693eaa7e0a8e71560c9a82b55fd54c2ae920a2ba5d2cde28bac7d1c01c9ba5

ENV DEBIAN_FRONTEND=noninteractive \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    CARGO_INCREMENTAL=0 \
    PATH=/usr/local/cargo/bin:$PATH

# ① 原生构建依赖（openssl-sys/cmake 等，后端编译用）。
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential pkg-config libssl-dev cmake perl curl ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# ② Rust 1.94，装在**与 backend-cache 相同的标准路径**；--no-modify-path 由上面的 ENV 接管。
RUN curl -sSf https://sh.rustup.rs \
      | sh -s -- -y --profile minimal --default-toolchain 1.94 --no-modify-path

# ③ 前端依赖：corepack 启用 pnpm，按 lockfile 装 node_modules（供 CI hydrate 复用）。
COPY frontend/ /src/frontend/
WORKDIR /src/frontend
RUN corepack enable && pnpm install --frozen-lockfile

# ④ Chromium + 其系统依赖（apt 一次固化，CI 不再跑 e2e:install）。
RUN pnpm e2e:install

# ⑤ 后端预热：e2e-ci 只跑 `cargo build -p platform-server -p platform-cli`，按此预热。
#    产物落到与 CI 一致的 target 路径，保证指纹可复用（只有本仓 crate 会在 CI 重编）。
COPY backend/ /src/backend/
WORKDIR /src/backend
# 单条 RUN 内完成 fetch → build → 精简 → 挪位：若把 `mv` 单独成一条 RUN，会让 target
# 被再复制一整个层（实测 +3.6GB）。合并后该层只留 /cache-target 与 registry。
# /workspace 在 CI 会被 copy-on-write 卷遮蔽，故产物要挪到非遮蔽路径，由 hydrate 回填
# （路径不变 ⇒ 指纹仍有效）。
# 注：node_modules 不挪，hydrate 直接从 /src/frontend/node_modules 拷（省一层）。
RUN cargo fetch --locked \
 && cargo build -p platform-server -p platform-cli --target-dir /workspace/backend/target \
 && rm -rf /workspace/backend/target/debug/incremental \
 && find /workspace/backend/target/debug -maxdepth 1 -type f -executable ! -name '*.so' -delete \
 && mv /workspace/backend/target /cache-target
