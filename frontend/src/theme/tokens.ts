/**
 * 设计 token 单层（`docs/interfaces.md` §16.3）。
 *
 * 所有色值 / 尺寸的**唯一来源**：色值经 `a-config-provider` 注入（见 `theme/antd.ts`），
 * `uno.config.ts` 从这里映射；**页面里不得再散写色值或尺寸**。
 *
 * 本文件保持**无依赖纯数据**，以便 vite 之外的构建（如 uno.config）也能安全引用。
 */

/** 语义色（success / warning / error / info）。 */
export const SEMANTIC_COLORS = {
  success: '#52c41a',
  warning: '#faad14',
  error: '#ff4d4f',
  info: '#1677ff',
} as const

/** 默认主题色。 */
export const DEFAULT_PRIMARY_COLOR = '#1677ff'

/** 可选主题色（设置页色板）。 */
export const PRIMARY_COLORS = ['#1677ff', '#722ed1', '#13c2c2', '#52c41a', '#fa8c16', '#eb2f96'] as const

/**
 * 字体栈：系统字体优先（不引入外部字体依赖，§16.3），显式补中文字体，
 * 避免落到 generic `sans-serif` 导致 Windows / macOS / Linux 三端字形不一致。
 */
export const FONT_SANS =
  '-apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans CJK SC", sans-serif'

/** 等宽字体：代码块 / JSON 片段 / 资源 URI。 */
export const FONT_MONO = 'ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace'

/** 基线 token（圆角 / 字号 / 控件高度 + 语义色 + 字体）。 */
export const BASE_TOKEN = {
  borderRadius: 8,
  borderRadiusLG: 12,
  fontSize: 14,
  fontFamily: FONT_SANS,
  controlHeight: 32,
  colorSuccess: SEMANTIC_COLORS.success,
  colorWarning: SEMANTIC_COLORS.warning,
  colorError: SEMANTIC_COLORS.error,
  colorInfo: SEMANTIC_COLORS.info,
} as const
