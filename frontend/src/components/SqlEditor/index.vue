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
import { setDiagnostics } from '@codemirror/lint'
import { EditorView, placeholder as placeholderExtension } from '@codemirror/view'
import type { DataSourceType } from '@/types/datasource'
import type { SqlSchemaMap } from '@/types/sql'

const props = withDefaults(
  defineProps<{
    modelValue: string
    dbType: DataSourceType
    schema?: SqlSchemaMap | null
    defaultSchema?: string | null
    theme: 'light' | 'dark'
    placeholder?: string
    diagnostic?: string | null
  }>(),
  { schema: null, defaultSchema: null, placeholder: '', diagnostic: null },
)

const emit = defineEmits<{
  (e: 'update:modelValue', value: string): void
  (e: 'statement', value: string | null): void
}>()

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
  const defaultSchema =
    props.defaultSchema && names.includes(props.defaultSchema)
      ? props.defaultSchema
      : names.includes('public')
        ? 'public'
        : names.includes('main')
          ? 'main'
          : names[0]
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

/** Whole-document diagnostic from the server-side read-only precheck. */
function applyDiagnostic(message: string | null) {
  const view = instance?.editorView
  if (!view) return
  const diagnostics = message
    ? [{ from: 0, to: view.state.doc.length, severity: 'error' as const, message }]
    : []
  view.dispatch(setDiagnostics(view.state, diagnostics))
}

/** Selected statements, else the statement under the cursor. */
function getCurrentStatement(): string | null {
  if (!instance) return null
  try {
    const selected = instance.getCurStatements().filter((statement) => statement.content.trim())
    if (selected.length > 0) {
      return selected.map((statement) => statement.content.trim()).join(';\n')
    }
    const nearby = instance.getNearbyStatement()
    return nearby?.content.trim() ? nearby.content : null
  } catch {
    return null
  }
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
        if (update.docChanged || update.selectionSet) emit('statement', getCurrentStatement())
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
  () => [props.dbType, props.schema, props.defaultSchema] as const,
  () => instance?.changeSQLConfig(buildConfig()),
)

watch(
  () => props.theme,
  (mode) => instance?.changeTheme(themeFor(mode)),
)

watch(
  () => props.diagnostic,
  (message) => applyDiagnostic(message),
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
