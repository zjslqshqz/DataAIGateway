import { fileURLToPath, URL } from 'node:url'
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import UnoCSS from 'unocss/vite'

/**
 * dev / preview 服务配置。
 *
 * 供 dev 镜像在容器内使用：默认监听 0.0.0.0，代理目标可用环境变量覆盖，
 * 便于容器内外共用同一份配置。
 * - `VITE_DEV_HOST` / `VITE_DEV_PORT`：监听地址与端口（默认 `0.0.0.0:5173`）
 * - `VITE_API_TARGET`：管理 API 代理目标（默认 `http://localhost:3000`）
 * - `VITE_MCP_TARGET`：MCP Streamable HTTP 代理目标（默认 `http://localhost:3001`）
 */
export default defineConfig(() => {
  const host = process.env.VITE_DEV_HOST ?? '0.0.0.0'
  const port = Number(process.env.VITE_DEV_PORT ?? 5173)
  const apiTarget = process.env.VITE_API_TARGET ?? 'http://localhost:3000'
  const mcpTarget = process.env.VITE_MCP_TARGET ?? 'http://localhost:3001'

  return {
    plugins: [vue(), UnoCSS()],
    resolve: {
      alias: {
        '@': fileURLToPath(new URL('./src', import.meta.url)),
      },
    },
    server: {
      host,
      port,
      // e2e（Playwright webServer）依赖固定端口，端口占用时直接失败而非静默换端口
      strictPort: true,
      proxy: {
        // 管理 API（BE-10，Axum 监听 3000）
        '/api': { target: apiTarget, changeOrigin: true },
        // MCP Streamable HTTP（BE-05，独立监听 3001；见规格书 §7）
        // 正则精确匹配 /mcp 及其子路径，避免误吞 SPA 路由 /mcp-tools
        '^/mcp(/|$)': { target: mcpTarget, changeOrigin: true },
      },
    },
    preview: {
      host,
      port: 4173,
      strictPort: true,
    },
  }
})
