<template>
  <div ref="container" class="sql-editor" data-testid="sql-editor"></div>
</template>

<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { createSQLEditorInstance, type SQLEditorInstance } from '@tidbcloud/tisqleditor'
import { bbedit, oneDark } from '@tidbcloud/codemirror-extension-themes'
import { sqlAutoCompletion } from '@tidbcloud/codemirror-extension-sql-autocomplete'
import { MySQL, PostgreSQL, SQLite, type SQLConfig } from '@codemirror/lang-sql'
import { Transaction } from '@codemirror/state'
import { EditorView, placeholder as placeholderExtension } from '@codemirror/view'
import type { DataSourceType } from '@/types/datasource'
import type { SqlSchemaMap } from '@/types/sql'

const props = withDefaults(
  defineProps<{
    modelValue: string
    dbType: DataSourceType
    schema?: SqlSchemaMap | null
    theme: 'light' | 'dark'
    placeholder?: string
  }>(),
  { schema: null, placeholder: '' },
)

const emit = defineEmits<{ (e: 'update:modelValue', value: string): void }>()

const container = ref<HTMLDivElement | null>(null)
let instance: SQLEditorInstance | null = null
let seq = 0

function dialectFor(dbType: DataSourceType) {
  if (dbType === 'postgres') return PostgreSQL
  if (dbType === 'sqlite') return SQLite
  return MySQL
}

function buildConfig(): SQLConfig {
  const schema = props.schema ?? undefined
  const names = Object.keys(schema ?? {})
  const defaultSchema = names.includes('public') ? 'public' : names.includes('main') ? 'main' : names[0]
  return {
    dialect: dialectFor(props.dbType),
    upperCaseKeywords: true,
    schema,
    defaultSchema,
  }
}

function themeFor(mode: 'light' | 'dark') {
  return mode === 'dark' ? oneDark : bbedit
}

function setValue(next: string) {
  const view = instance?.editorView
  if (!view) return
  const current = view.state.doc.toString()
  if (current === next) return
  // Programmatic sync (template load / replay) must not flood the undo stack.
  view.dispatch({
    changes: { from: 0, to: current.length, insert: next },
    annotations: Transaction.addToHistory.of(false),
  })
}

function getValue(): string {
  return instance?.editorView.state.doc.toString() ?? props.modelValue
}

function focus() {
  instance?.editorView.focus()
}

onMounted(() => {
  if (!container.value) return
  seq += 1
  instance = createSQLEditorInstance({
    editorId: `sql-editor-${seq}`,
    doc: props.modelValue,
    sqlConfig: buildConfig(),
    theme: themeFor(props.theme),
    basicSetupOptions: { autocompletion: false },
    extraExts: [
      EditorView.lineWrapping,
      placeholderExtension(props.placeholder),
      sqlAutoCompletion(),
      EditorView.updateListener.of((update) => {
        if (update.docChanged) emit('update:modelValue', update.state.doc.toString())
      }),
    ],
  })
  container.value.appendChild(instance.editorView.dom)
})

onBeforeUnmount(() => {
  instance?.editorView.destroy()
  instance = null
  container.value?.replaceChildren()
})

watch(
  () => props.modelValue,
  (next) => setValue(next),
)

watch(
  () => [props.dbType, props.schema] as const,
  () => instance?.changeSQLConfig(buildConfig()),
)

watch(
  () => props.theme,
  (mode) => instance?.changeTheme(themeFor(mode)),
)

defineExpose({ getValue, setValue, focus })
</script>

<style scoped>
.sql-editor {
  height: 200px;
  overflow: hidden;
  border: 1px solid var(--app-border);
  border-radius: var(--app-radius-lg);
  background: var(--app-bg-container);
}

.sql-editor:focus-within {
  border-color: var(--app-focus-ring);
  box-shadow: 0 0 0 2px rgb(12 166 242 / 15%);
}
</style>
