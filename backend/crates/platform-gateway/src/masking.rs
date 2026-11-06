//! Column masking on the way out (B4, interfaces.md §25).
//!
//! Applied once, in [`McpRouter::dispatch`](crate::router::McpRouter::dispatch),
//! so the MCP transport and the REST mirror share one enforcement point. Policy
//! lookup failures fail the call instead of returning unmasked rows.

use async_trait::async_trait;
use platform_core::PlatformError;
use platform_storage::{ColumnMask, ColumnMaskRepo, MaskStrategy};
use serde_json::{Map, Value};

/// Where the gateway gets the mask set for one `(tenant, data source)`.
#[async_trait]
pub trait MaskProvider: Send + Sync {
    async fn masks_for(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Vec<ColumnMask>, PlatformError>;
}

/// Production provider: reads policy + source masks on every call (no cache
/// window), so a policy edit applies to the next call (§37.3).
#[derive(Clone)]
pub struct DbMaskProvider {
    repo: ColumnMaskRepo,
}

impl DbMaskProvider {
    pub fn new(repo: ColumnMaskRepo) -> Self {
        Self { repo }
    }
}

#[async_trait]
impl MaskProvider for DbMaskProvider {
    async fn masks_for(
        &self,
        tenant_id: &str,
        datasource_id: &str,
    ) -> Result<Vec<ColumnMask>, PlatformError> {
        self.repo.effective_list(tenant_id, datasource_id).await
    }
}

/// Mask every `{columns, rows}` pair inside `value` (including nested ones such
/// as `statements[].{columns,rows}`). Column names compare case-insensitively.
pub fn apply_masks(value: &mut Value, masks: &[ColumnMask]) {
    if masks.is_empty() {
        return;
    }
    match value {
        Value::Object(map) => {
            mask_row_set(map, masks);
            for nested in map.values_mut() {
                apply_masks(nested, masks);
            }
        }
        Value::Array(items) => {
            for item in items {
                apply_masks(item, masks);
            }
        }
        _ => {}
    }
}

fn mask_row_set(map: &mut Map<String, Value>, masks: &[ColumnMask]) {
    let Some(Value::Array(columns)) = map.get("columns") else {
        return;
    };
    let names: Vec<String> = columns
        .iter()
        .map(|column| column.as_str().unwrap_or_default().to_ascii_lowercase())
        .collect();
    if names.is_empty() {
        return;
    }
    let Some(Value::Array(rows)) = map.get_mut("rows") else {
        return;
    };
    for row in rows.iter_mut() {
        let Value::Array(cells) = row else {
            continue;
        };
        for (index, cell) in cells.iter_mut().enumerate() {
            let Some(name) = names.get(index) else {
                break;
            };
            if let Some(mask) = masks
                .iter()
                .find(|mask| mask.column.eq_ignore_ascii_case(name))
            {
                *cell = mask_value(cell, mask.strategy);
            }
        }
    }
}

/// Replace one cell according to §25.2.
pub fn mask_value(current: &Value, strategy: MaskStrategy) -> Value {
    if current.is_null() {
        return Value::Null;
    }
    match strategy {
        MaskStrategy::Null => Value::Null,
        MaskStrategy::Full => Value::String("***".into()),
        MaskStrategy::Partial => match current.as_str() {
            Some(text) if text.chars().count() > 8 => {
                let chars: Vec<char> = text.chars().collect();
                let keep = 2;
                let masked: String = "*".repeat(chars.len() - keep * 2);
                format!(
                    "{}{}{}",
                    chars[..keep].iter().collect::<String>(),
                    masked,
                    chars[chars.len() - keep..].iter().collect::<String>()
                )
                .into()
            }
            _ => Value::String("***".into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GatewayError, McpRouter, ToolBackend, ToolDescriptor};
    use platform_core::{Role, TenantContext};
    use std::sync::Arc;

    fn mask(column: &str, strategy: MaskStrategy) -> ColumnMask {
        ColumnMask {
            column: column.into(),
            strategy,
            updated_at: None,
        }
    }

    #[test]
    fn full_partial_and_null_follow_the_contract() {
        assert_eq!(
            mask_value(&Value::String("a@b.com".into()), MaskStrategy::Full),
            Value::String("***".into())
        );
        assert_eq!(
            mask_value(&Value::from(42), MaskStrategy::Full),
            Value::String("***".into())
        );
        assert_eq!(mask_value(&Value::Null, MaskStrategy::Full), Value::Null);

        // Boundary: 8 characters stays full; 9 keeps 2 + 2.
        assert_eq!(
            mask_value(&Value::String("12345678".into()), MaskStrategy::Partial),
            Value::String("***".into())
        );
        assert_eq!(
            mask_value(&Value::String("123456789".into()), MaskStrategy::Partial),
            Value::String("12*****89".into())
        );
        assert_eq!(
            mask_value(&Value::from(true), MaskStrategy::Partial),
            Value::String("***".into())
        );

        assert_eq!(
            mask_value(&Value::String("x".into()), MaskStrategy::Null),
            Value::Null
        );
        assert_eq!(mask_value(&Value::Null, MaskStrategy::Null), Value::Null);
    }

    #[test]
    fn apply_masks_matches_column_names_case_insensitively() {
        let mut value = serde_json::json!({
            "columns": ["Email", "id"],
            "rows": [["a@b.com", 7]],
        });
        apply_masks(&mut value, &[mask("email", MaskStrategy::Full)]);
        assert_eq!(value["columns"][0], "Email", "column names unchanged");
        assert_eq!(value["rows"][0][0], "***");
        assert_eq!(value["rows"][0][1], 7, "unmasked columns untouched");
        assert_eq!(value["rows"].as_array().unwrap().len(), 1);
    }

    struct RowsBackend;

    #[async_trait::async_trait]
    impl ToolBackend for RowsBackend {
        fn targets(&self) -> Vec<String> {
            vec!["ds1".into()]
        }
        fn list_tools(&self, _ctx: &TenantContext) -> Vec<ToolDescriptor> {
            vec![ToolDescriptor::new(
                "ds1_execute_query".to_string(),
                "d",
                serde_json::json!({"type": "object"}),
            )]
        }
        async fn call(
            &self,
            _ctx: &TenantContext,
            _tool_name: &str,
            _args: Value,
        ) -> Result<Value, GatewayError> {
            Ok(serde_json::json!({
                "columns": ["email", "phone", "id"],
                "rows": [["a@b.com", "+12345678901", 7]],
                "truncated": false,
            }))
        }
    }

    struct StaticMasks(Vec<ColumnMask>);

    #[async_trait::async_trait]
    impl MaskProvider for StaticMasks {
        async fn masks_for(
            &self,
            _tenant_id: &str,
            _datasource_id: &str,
        ) -> Result<Vec<ColumnMask>, PlatformError> {
            Ok(self.0.clone())
        }
    }

    #[tokio::test]
    async fn dispatch_masks_rows_by_column_name() {
        let router = McpRouter::with_backend(vec!["ds1".into()], Arc::new(RowsBackend)).with_masks(
            Arc::new(StaticMasks(vec![
                mask("email", MaskStrategy::Full),
                mask("phone", MaskStrategy::Partial),
            ])),
        );
        let ctx = TenantContext {
            tenant_id: "t1".into(),
            user_id: Some("u1".into()),
            role: Role::Admin,
            datasource_ids: Vec::new(),
        };

        let out = router
            .dispatch("ds1_execute_query", serde_json::json!({}), &ctx)
            .await
            .expect("dispatch");
        assert_eq!(out["columns"][0], "email");
        assert_eq!(out["rows"][0][0], "***");
        assert_eq!(out["rows"][0][1], "+1********01");
        assert_eq!(out["rows"][0][2], 7, "id is not masked");
    }
}
