import { fileURLToPath, URL } from 'node:url'
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import UnoCSS from 'unocss/vite'

export default defineConfig({
  plugins: [vue(), UnoCSS()],
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
    },
  },
  server: {
    port: 5173,
    proxy: {
      // 管理 API（BE-10，Axum 监听 3000）
      '/api': { target: 'http://localhost:3000', changeOrigin: true },
      // MCP Streamable HTTP（BE-05，SDK 内置 Hyper 服务器独立监听 3001；见规格书 §7）
      // 用正则精确匹配 /mcp 及其子路径，避免误吞 SPA 路由 /mcp-tools
      '^/mcp(/|$)': { target: 'http://localhost:3001', changeOrigin: true },
    },
  },
})
