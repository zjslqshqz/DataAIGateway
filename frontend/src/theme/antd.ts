import { theme as antdTheme } from 'ant-design-vue'
import { BASE_TOKEN } from './tokens'

/** 组装 antd 主题：算法（亮/暗）+ 基线 token + 主题色（§16.3 的注入点）。 */
export function buildTheme(mode: 'light' | 'dark', colorPrimary: string) {
  return {
    algorithm: mode === 'dark' ? antdTheme.darkAlgorithm : antdTheme.defaultAlgorithm,
    token: {
      ...BASE_TOKEN,
      colorPrimary,
      // 页面底色：与 tokens.css 的 --app-bg-layout 保持一致（卡片浮在浅灰底上）。
      colorBgLayout: mode === 'dark' ? '#0b0b0c' : '#f5f7fa',
      // 说明性文字（统计标题 / 卡片描述）从默认 45% 提到 55%：白底约 4.7:1，达 WCAG AA。
      colorTextDescription: mode === 'dark' ? 'rgba(255, 255, 255, 0.65)' : 'rgba(0, 0, 0, 0.55)',
    },
  }
}
