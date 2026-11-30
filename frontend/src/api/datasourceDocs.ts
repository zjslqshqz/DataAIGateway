import { request } from './request'

/** §54: versioned data-source documentation. */
export type DocStatus = 'generating' | 'draft' | 'published' | 'archived' | 'failed'

export interface DocRevisionSummary {
  revision_id: string
  status: DocStatus
  generator: string
  table_count: number
  truncated: boolean
  created_at: string
  published_at: string | null
  error: string | null
}

export interface DatasourceDocs {
  published: DocRevisionSummary | null
  latest: DocRevisionSummary | null
  stale: boolean
}

export interface DocTableSummary {
  schema: string
  table: string
  table_type: string | null
  summary: string
}

export interface DatasourceDocRevision {
  revision_id: string
  status: DocStatus
  generator: string
  source_fingerprint: string
  overview_md: string
  table_count: number
  truncated: boolean
  model: string | null
  prompt_version: string | null
  error: string | null
  created_at: string
  published_at: string | null
  tables: DocTableSummary[]
}

export interface DatasourceDocTable {
  schema: string
  table: string
  content_md: string
}

export interface DocCheckResult {
  stale: boolean
  current_fingerprint: string
  published_fingerprint: string | null
}

export function getDocs(sourceId: string) {
  return request<DatasourceDocs>({ url: `/datasources/${sourceId}/docs`, method: 'get' })
}

export function generateDocs(
  sourceId: string,
  body: { schemas?: string[]; tables?: string[]; use_ai?: boolean } = {},
) {
  return request<{ revision_id: string; status: DocStatus }>({
    url: `/datasources/${sourceId}/docs/generate`,
    method: 'post',
    data: body,
  })
}

export function getRevision(sourceId: string, revisionId: string) {
  return request<DatasourceDocRevision>({
    url: `/datasources/${sourceId}/docs/revisions/${revisionId}`,
    method: 'get',
  })
}

function tablePath(sourceId: string, revisionId: string, schema: string, table: string) {
  return `/datasources/${sourceId}/docs/revisions/${revisionId}/tables/${encodeURIComponent(
    schema || '_',
  )}/${encodeURIComponent(table)}`
}

export function getTableDoc(sourceId: string, revisionId: string, schema: string, table: string) {
  return request<DatasourceDocTable>({
    url: tablePath(sourceId, revisionId, schema, table),
    method: 'get',
  })
}

export function updateTableDoc(
  sourceId: string,
  revisionId: string,
  schema: string,
  table: string,
  contentMd: string,
) {
  return request<DatasourceDocTable>({
    url: tablePath(sourceId, revisionId, schema, table),
    method: 'put',
    data: { content_md: contentMd },
  })
}

export function publishRevision(sourceId: string, revisionId: string) {
  return request<DatasourceDocRevision>({
    url: `/datasources/${sourceId}/docs/revisions/${revisionId}/publish`,
    method: 'post',
  })
}

export function checkDocs(sourceId: string) {
  return request<DocCheckResult>({ url: `/datasources/${sourceId}/docs/check`, method: 'post' })
}
