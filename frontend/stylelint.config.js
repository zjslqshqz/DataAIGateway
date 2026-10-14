/** Stylelint 配置（t25）：CSS 与 Vue SFC 的 <style> 块 */
export default {
  extends: ['stylelint-config-standard'],
  overrides: [
    {
      files: ['**/*.vue'],
      customSyntax: 'postcss-html',
    },
  ],
  rules: {
    // 允许 ant/vue 生态常用的类名与自定义属性风格
    'selector-class-pattern': null,
    'custom-property-pattern': null,
    'no-descending-specificity': null,
  },
}
