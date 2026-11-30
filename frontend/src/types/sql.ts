import type { DataSourceType } from '@/types/datasource'

/** schema → table → columns（P1 列为空，只做关键字/表名补全）。 */
export type SqlSchemaMap = Record<string, Record<string, string[]>>

/** Result of resolving the SQL editor's dialect + completion schema. */
export interface SqlSchemaContext {
  dbType: DataSourceType
  schema: SqlSchemaMap | null
  /** True when the table list was capped for completion. */
  truncated: boolean
}
