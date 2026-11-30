import { fileURLToPath, URL } from 'node:url'
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import UnoCSS from 'unocss/vite'
import Components from 'unplugin-vue-components/vite'
import { AntDesignVueResolver } from 'unplugin-vue-components/resolvers'

/**
 * dev / preview 服务配置。
 *
 * 供 dev 镜像在容器内使用：默认监听 0.0.0.0，代理目标可用环境变量覆盖，
 * 便于容器内外共用同一份配置。
 * - `VITE_DEV_HOST` / `VITE_DEV_PORT`：监听地址与端口（默认 `0.0.0.0:5173`）
 * - `VITE_API_TARGET`：管理 API 代理目标（默认 `http://localhost:3000`）
 * - `VITE_MCP_TARGET`：MCP Streamable HTTP 代理目标（默认 `http://localhost:3001`）
 *
 * 构建侧：
 * - ant-design-vue 按需引入（unplugin-vue-components + AntDesignVueResolver），
 *   只有模板里用到的组件才进产物；antd v4 为 CSS-in-JS，故 `importStyle: false`，
 *   仅保留 `ant-design-vue/dist/reset.css` 做基础重置。
 * - 第三方依赖按 vue / antd / echarts / 其余 vendor 分组，避免单 chunk 超过 500 kB。
 */
export default defineConfig(() => {
  const host = process.env.VITE_DEV_HOST ?? '0.0.0.0'
  const port = Number(process.env.VITE_DEV_PORT ?? 5173)
  const apiTarget = process.env.VITE_API_TARGET ?? 'http://localhost:3000'
  const mcpTarget = process.env.VITE_MCP_TARGET ?? 'http://localhost:3001'

  return {
    plugins: [
      vue(),
      UnoCSS(),
      Components({
        dts: 'src/components.d.ts',
        resolvers: [AntDesignVueResolver({ importStyle: false })],
      }),
    ],
    resolve: {
      alias: {
        '@': fileURLToPath(new URL('./src', import.meta.url)),
      },
    },
    build: {
      rolldownOptions: {
        output: {
          codeSplitting: {
            groups: [
              {
                name: 'vue',
                test: /node_modules[\\/](@vue|vue|vue-router|pinia|vue-i18n|@intlify)[\\/]/,
                priority: 30,
              },
              {
                name: 'antd',
                test: /node_modules[\\/](ant-design-vue|@ctrl|vue-types|dayjs|async-validator|stylis)[\\/]/,
                priority: 25,
              },
              {
                name: 'antd-icons',
                test: /node_modules[\\/]@ant-design[\\/]/,
                priority: 26,
              },
              {
                name: 'echarts',
                test: /node_modules[\\/](echarts|zrender|vue-echarts)[\\/]/,
                priority: 25,
              },
              {
                // SQL editor (TiSQLEditor + CodeMirror) is lazily imported by
                // the tool invoker; keep it out of the always-loaded vendor chunk.
                name: 'sql-editor',
                test: /node_modules[\\/](@codemirror|@lezer|@tidbcloud|@marijn|sql-formatter|nearley|argparse)[\\/]/,
                priority: 20,
              },
              {
                name: 'vendor',
                test: /node_modules[\\/]/,
                priority: 10,
              },
            ],
          },
        },
      },
    },
    server: {
      host,
      port,
      // e2e（Playwright webServer）依赖固定端口，端口占用时直接失败而非静默换端口
      strictPort: true,
      proxy: {
        // 管理 API（BE-10，Axum 监听 3000）
        // 正则精确匹配 /api 及其子路径：前缀写法 '/api' 会连 SPA 路由 /api-keys 一起
        // 代理给后端（404 空页，e2e 15-api-keys 因此整页渲染不出来）。与下方 /mcp 同口径。
        '^/api(/|$)': { target: apiTarget, changeOrigin: true },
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
