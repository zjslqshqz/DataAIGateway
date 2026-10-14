import { defineConfig, presetUno } from 'unocss'
import { DEFAULT_PRIMARY_COLOR, SEMANTIC_COLORS } from './src/theme/tokens'

/**
 * UnoCSS 只做**映射**：语义色来自 `src/theme/tokens.ts` 的单一来源（§16.3）。
 * 不要在页面里写 `text-[#...]` 之类的裸色值——用这里的 `text-primary` 等。
 */
export default defineConfig({
  presets: [presetUno()],
  theme: {
    colors: {
      primary: DEFAULT_PRIMARY_COLOR,
      success: SEMANTIC_COLORS.success,
      warning: SEMANTIC_COLORS.warning,
      error: SEMANTIC_COLORS.error,
      info: SEMANTIC_COLORS.info,
    },
  },
})
