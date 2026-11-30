import type { DataSourceType } from '@/types/datasource'

/** schema → table → columns（P1 列为空，只做关键字/表名补全）。 */
export type SqlSchemaMap = Record<string, Record<string, string[]>>

/** Result of resolving the SQL editor's dialect + completion schema. */
export interface SqlSchemaContext {
  dbType: DataSourceType
  schema: SqlSchemaMap | null
  /** Schema the server resolved as default (completion lists its tables first). */
  defaultSchema?: string
  /** True when the table/column metadata was capped for completion. */
  truncated: boolean
}

/** `GET /datasources/{id}/schema` (§52). */
export interface SchemaColumn {
  name: string
  data_type: string
}

export interface SchemaTable {
  name: string
  columns: SchemaColumn[]
}

export interface DataSourceSchema {
  schema: string
  tables: SchemaTable[]
  truncated: boolean
  next_cursor?: string | null
}

/** `GET /datasources/{id}/tables` (§53): all schema/table names, no columns. */
export interface SchemaTableName {
  schema: string
  name: string
}

export interface DataSourceTableCatalog {
  schemas: string[]
  tables: SchemaTableName[]
  truncated: boolean
}
