import { theme as antdTheme } from 'ant-design-vue'
import { BASE_TOKEN } from './tokens'

/** 组装 antd 主题：算法（亮/暗）+ 基线 token + 主题色（§16.3 的注入点）。 */
export function buildTheme(mode: 'light' | 'dark', colorPrimary: string) {
  return {
    algorithm: mode === 'dark' ? antdTheme.darkAlgorithm : antdTheme.defaultAlgorithm,
    token: { ...BASE_TOKEN, colorPrimary },
  }
}
