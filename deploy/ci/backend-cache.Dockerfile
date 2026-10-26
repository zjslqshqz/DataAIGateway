# 跨节点 CI 缓存镜像（供 .cnb.yml 的 backend-ci 通过 `docker:cache` 复用）。
#
# 目的：消除 PR CI「冷节点从头编译」的最坏情况。
#   `docker.volumes: …:copy-on-write` 只是**节点本地**缓存，流水线会在多个构建
#   节点间漂移；落到冷节点时 target/ 为空 → 第三方依赖全部重编（clippy 1m9s↔3m43s、
#   整体 5m10s–10m3s 的方差即来源于此）。跨节点共享的唯一官方手段是把依赖编进镜像
#   （见 docs.cnb.cool /zh/build/pipeline-cache.md「跨节点缓存」）。
#
# 版本键 = sha1(本文件 + versionBy + buildArgs + target + arch)，versionBy 见 .cnb.yml
#   （只含 backend/Cargo.lock）。只有 Cargo.lock / 本文件变化才重建镜像；源码变更
#   不触发重建，于是第三方依赖的编译产物可跨节点复用，只有本仓 crate 重编。
# ── CI4：基础镜像按 digest 固定。tag（如 rust:1.94-slim）会被上游重新指向，本仓已被
#    底层 libc 漂移坑过一次（e2e 链接到 glibc 2.41 的产物 → `__isoc23_sscanf` undefined
#    symbol），故 4 个 Dockerfile 里的 FROM 一律写成 `<tag>@sha256:<index digest>`。
#    同一 digest 在其他文件：deploy/Dockerfile.allinone（rust:1.94-slim / node:20-alpine /
#    debian:trixie-slim）、deploy/Dockerfile.dev（rust:1.94-slim）、
#    deploy/ci/e2e-cache.Dockerfile（node:20-bookworm）。
#
#    刷新（升级上游补丁 / 修 CVE 时，四处的 digest 要**一起**改，否则缓存镜像与
#    编译作业会退回「不同 glibc」的老问题）：
#      docker buildx imagetools inspect rust:1.94-slim | head -3
#      docker buildx imagetools inspect node:20-alpine | head -3
#      docker buildx imagetools inspect node:20-bookworm | head -3
#      docker buildx imagetools inspect debian:trixie-slim | head -3
#    取输出的 `Digest: sha256:…`（多架构 index，不是某个平台的 manifest），替换即可；
#    改完等一次 docker:cache 重建（versionBy 含本文件，改本文件必然触发）。
FROM rust:1.94-slim@sha256:cf09adf8c3ebaba10779e5c23ff7fe4df4cccdab8a91f199b0c142c53fef3e1a

# 原生构建依赖：openssl-sys(via hashicorp_vault→native-tls) 需 pkg-config + libssl-dev；
# aws-lc-sys(via rust-mcp-sdk→jsonwebtoken) 需 cmake。
RUN apt-get update && apt-get install -y --no-install-recommends \
      pkg-config libssl-dev cmake perl \
    && rm -rf /var/lib/apt/lists/*

# rust:*-slim 默认不含 clippy / rustfmt。
RUN rustup component add clippy rustfmt

# CI 不需要增量编译：既省镜像体积（incremental 目录曾达 ~2GB），也避免跨容器的
# 指纹不一致。.cnb.yml 的 backend-ci 同步设了同名 env，保证两侧指纹一致。
ENV CARGO_INCREMENTAL=0

# 源码放在 /src（不占用 /workspace，避免与 CI 侧 git checkout 到 /workspace 冲突）；
# 编译产物统一输出到 /workspace/backend/target —— 与 CI 编译时的 target 路径**完全一致**，
# 否则 cargo/rustc 会因输出目录不同判指纹失效、全量重编，缓存就白做了。
WORKDIR /src
COPY backend/ /src/

RUN cargo fetch --locked
# 预热第三方依赖（含 dev-dependencies：--all-targets 才会带上 testcontainers 等）。
# 这是冷节点最耗时的部分。
RUN cargo build  --workspace --all-targets --target-dir /workspace/backend/target
# 再预热 clippy 的 rmeta（clippy 与 build 的 fingerprint 不同；只 prewarm build 的话
# CI 的 clippy 门禁仍会重编依赖）。
RUN cargo clippy --workspace --all-targets --target-dir /workspace/backend/target -- -D warnings

# 精简镜像：删掉 incremental，以及本仓 crate 的**最终二进制/测试可执行文件**
# （每次 PR 都会因源码变更重新链接，缓存它们无意义）。保留 deps/ 的 rlib|rmeta 与
# build/ 的构建脚本输出——它们才是可跨 PR 复用的依赖产物。
RUN rm -rf /workspace/backend/target/debug/incremental \
 && find /workspace/backend/target/debug/deps -maxdepth 1 -type f -executable ! -name '*.so' -delete \
 && find /workspace/backend/target/debug      -maxdepth 1 -type f -executable ! -name '*.so' -delete

# /workspace/backend/target 在 CI 会被 copy-on-write 卷遮蔽，故把预热产物挪到非遮蔽
# 路径，由 backend-ci 的 hydrate 阶段在冷节点回填（路径不变 ⇒ 指纹仍有效）。
RUN mv /workspace/backend/target /cache-target
