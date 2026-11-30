export interface TableRef {
  schema?: string
  table: string
}

const STOP_WORDS = new Set(['select', 'values', 'lateral', 'unnest', 'generate_series', 'json_table'])

/**
 * Best-effort extraction of tables referenced by FROM / JOIN in a SQL string.
 * Handles `schema.table`, quoted identifiers, comma-separated FROM lists and
 * `ON` / `USING` aliases. Subqueries and CTE names are returned as plain names;
 * the caller resolves them against the known schema map (unknown names are
 * ignored), so this stays purely syntactic.
 */
export function referencedTables(sql: string): TableRef[] {
  const cleaned = stripLiteralsAndComments(sql)
  const refs: TableRef[] = []
  const seen = new Set<string>()
  const segment =
    /\b(?:from|join)\s+([\s\S]+?)(?=\b(?:where|group\s+by|order\s+by|having|limit|join|left|right|inner|outer|full|cross|on|using|union|except|intersect|returning|set|values)\b|;|$)/gi
  let match: RegExpExecArray | null
  while ((match = segment.exec(cleaned)) !== null) {
    for (const part of splitTopLevel(match[1])) {
      const ref = parseTablePart(part)
      if (!ref) continue
      const key = `${(ref.schema ?? '').toLowerCase()}.${ref.table.toLowerCase()}`
      if (seen.has(key)) continue
      seen.add(key)
      refs.push(ref)
    }
  }
  return refs
}

function stripLiteralsAndComments(sql: string): string {
  return sql
    .replace(/--[^\n]*/g, ' ')
    .replace(/\/\*[\s\S]*?\*\//g, ' ')
    .replace(/'(?:''|[^'])*'/g, "''")
}

function splitTopLevel(segment: string): string[] {
  const parts: string[] = []
  let depth = 0
  let start = 0
  for (let i = 0; i < segment.length; i += 1) {
    const ch = segment[i]
    if (ch === '(') depth += 1
    else if (ch === ')') depth = Math.max(0, depth - 1)
    else if (ch === ',' && depth === 0) {
      parts.push(segment.slice(start, i))
      start = i + 1
    }
  }
  parts.push(segment.slice(start))
  return parts
}

function parseTablePart(raw: string): TableRef | null {
  let part = raw.trim()
  if (!part || part.startsWith('(')) return null
  part = part.replace(/^only\s+/i, '')
  const identifier =
    /^((?:"(?:[^"]|"")*"|`[^`]*`|[A-Za-z_][\w$]*)(?:\s*\.\s*(?:"(?:[^"]|"")*"|`[^`]*`|[A-Za-z_][\w$]*))?)/.exec(
      part,
    )
  if (!identifier) return null
  const pieces = identifier[1].split('.').map(stripQuotes)
  if (pieces.length === 2) {
    if (!pieces[0] || !pieces[1]) return null
    if (STOP_WORDS.has(pieces[1].toLowerCase())) return null
    return { schema: pieces[0], table: pieces[1] }
  }
  if (!pieces[0] || STOP_WORDS.has(pieces[0].toLowerCase())) return null
  return { table: pieces[0] }
}

function stripQuotes(value: string): string {
  const trimmed = value.trim()
  if (trimmed.startsWith('"') && trimmed.endsWith('"')) {
    return trimmed.slice(1, -1).replace(/""/g, '"')
  }
  if (trimmed.startsWith('`') && trimmed.endsWith('`')) {
    return trimmed.slice(1, -1)
  }
  return trimmed
}
