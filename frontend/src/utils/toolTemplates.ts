/**
 * 「调用模板」（`docs/optimization-plan.md` §2.6）本地持久化。
 *
 * 按决策（`docs/interfaces.md` §15.3）模板只存浏览器 `localStorage`，
 * `key` 固定为 `dai.toolTemplates.v1`；将来若要团队共享再升级为后端表方案。
 */
export interface ToolTemplate {
  id: string
  name: string
  tool: string
  args: Record<string, unknown>
  createdAt: number
}

export const TOOL_TEMPLATES_KEY = 'dai.toolTemplates.v1'

export function listTemplates(): ToolTemplate[] {
  try {
    const raw = localStorage.getItem(TOOL_TEMPLATES_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw)
    return Array.isArray(parsed) ? (parsed as ToolTemplate[]) : []
  } catch {
    return []
  }
}

function persist(items: ToolTemplate[]): void {
  localStorage.setItem(TOOL_TEMPLATES_KEY, JSON.stringify(items))
}

/** 新增模板（同名工具下重名则覆盖），返回落库后的记录。 */
export function saveTemplate(input: {
  name: string
  tool: string
  args: Record<string, unknown>
}): ToolTemplate {
  const items = listTemplates().filter((t) => !(t.tool === input.tool && t.name === input.name))
  const record: ToolTemplate = {
    id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
    name: input.name,
    tool: input.tool,
    args: input.args,
    createdAt: Date.now(),
  }
  persist([record, ...items])
  return record
}

export function removeTemplate(id: string): void {
  persist(listTemplates().filter((t) => t.id !== id))
}
