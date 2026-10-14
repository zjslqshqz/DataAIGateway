# OPS-02: 前端静态站点镜像（多阶段构建）
# 构建上下文 = frontend/（见 docker-compose.yml: build: ./frontend）
FROM node:20-alpine AS builder
WORKDIR /app
RUN corepack enable
# pnpm-workspace.yaml carries `minimumReleaseAgeExclude` / `allowBuilds`; without
# it the frozen install is rejected by the supply-chain policy.
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
RUN pnpm install --frozen-lockfile
COPY . .
RUN pnpm build

FROM nginx:alpine
COPY --from=builder /app/dist /usr/share/nginx/html
COPY nginx.conf /etc/nginx/conf.d/default.conf
EXPOSE 80
