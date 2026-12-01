//! AI session workspace DTOs (`interfaces.md §57`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::response::ApiError;

pub const MAX_SESSIONS_PER_USER: i64 = 50;
pub const MAX_CONTEXT_TABLES: usize = 50;
pub const MAX_CONTEXT_DATASOURCES: usize = 50;
pub const MAX_CONTEXT_BYTES: usize = 64 * 1024;
pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_PROMPT_BYTES: usize = 16 * 1024;
pub const MAX_TEMPLATE_NAME_CHARS: usize = 64;

/// `POST /api/v1/ai/sessions`.
#[derive(Debug, Deserialize)]
pub struct CreateAiSessionRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub context: Option<Value>,
}

impl CreateAiSessionRequest {
    /// Trim/limit the title and validate the context snapshot (§57.3).
    pub fn into_parts(self) -> Result<(String, Value), ApiError> {
        let title = self.title.unwrap_or_default().trim().to_string();
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(ApiError::bad_request("title is too long"));
        }
        let context = self
            .context
            .unwrap_or_else(|| Value::Object(Default::default()));
        validate_context(&context)?;
        Ok((title, context))
    }
}

fn string_array<'a>(
    value: Option<&'a Value>,
    field: &str,
) -> Result<Option<&'a [Value]>, ApiError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(items) = value.as_array() else {
        return Err(ApiError::bad_request(format!("{field} must be an array")));
    };
    if items.iter().any(|item| !item.is_string()) {
        return Err(ApiError::bad_request(format!(
            "{field} entries must be strings"
        )));
    }
    Ok(Some(items.as_slice()))
}

fn validate_context(context: &Value) -> Result<(), ApiError> {
    let Some(obj) = context.as_object() else {
        return Err(ApiError::bad_request("context must be an object"));
    };
    if let Some(ids) = string_array(obj.get("datasource_ids"), "datasource_ids")? {
        if ids.len() > MAX_CONTEXT_DATASOURCES {
            return Err(ApiError::bad_request(
                "ai_context_too_large: too many data sources",
            ));
        }
    }
    if let Some(tables) = obj.get("tables") {
        let Some(items) = tables.as_array() else {
            return Err(ApiError::bad_request("tables must be an array"));
        };
        if items.len() > MAX_CONTEXT_TABLES {
            return Err(ApiError::bad_request(
                "ai_context_too_large: too many tables",
            ));
        }
        for item in items {
            let Some(table) = item.as_object() else {
                return Err(ApiError::bad_request(
                    "tables entries must be objects with schema/table",
                ));
            };
            let ok = table.get("schema").and_then(Value::as_str).is_some()
                && table.get("table").and_then(Value::as_str).is_some();
            if !ok {
                return Err(ApiError::bad_request(
                    "tables entries must be objects with schema/table",
                ));
            }
        }
    }
    if serde_json::to_vec(context)
        .map(|raw| raw.len())
        .unwrap_or(0)
        > MAX_CONTEXT_BYTES
    {
        return Err(ApiError::bad_request(
            "ai_context_too_large: context exceeds 64 KiB",
        ));
    }
    Ok(())
}

/// `POST /api/v1/ai/sessions/{id}/messages`.
#[derive(Debug, Deserialize)]
pub struct AiMessageRequest {
    pub content: String,
    #[serde(default)]
    pub prompt_template_id: Option<String>,
    #[serde(default)]
    pub use_tools: Option<bool>,
    /// §57.5.1: per-message approval for the write tool (needs the deployment
    /// switch and the §20 gates as well).
    #[serde(default)]
    pub approve_write_tools: Option<bool>,
}

/// `GET /api/v1/ai/sessions` query.
#[derive(Debug, Deserialize)]
pub struct AiSessionListQuery {
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AiSessionSummaryDto {
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct AiSessionListDto {
    pub items: Vec<AiSessionSummaryDto>,
}

#[derive(Debug, Serialize)]
pub struct AiSessionDto {
    pub id: String,
    pub title: String,
    pub context: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct AiMessageDto {
    pub seq: i64,
    pub role: String,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct AiToolCallDto {
    pub message_seq: i64,
    pub call_index: i32,
    pub tool_name: String,
    pub arguments: Value,
    pub status: String,
    pub result_excerpt: Option<String>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct AiSessionDetailDto {
    pub id: String,
    pub title: String,
    pub context: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub messages: Vec<AiMessageDto>,
    pub tool_calls: Vec<AiToolCallDto>,
}

impl From<platform_storage::AiSessionSummary> for AiSessionSummaryDto {
    fn from(row: platform_storage::AiSessionSummary) -> Self {
        Self {
            id: row.id,
            title: row.title,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<platform_storage::AiSession> for AiSessionDto {
    fn from(row: platform_storage::AiSession) -> Self {
        Self {
            id: row.id,
            title: row.title,
            context: row.context,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

impl From<platform_storage::AiMessage> for AiMessageDto {
    fn from(row: platform_storage::AiMessage) -> Self {
        Self {
            seq: row.seq,
            role: row.role,
            content: row.content,
            created_at: row.created_at,
        }
    }
}

impl From<platform_storage::AiToolCall> for AiToolCallDto {
    fn from(row: platform_storage::AiToolCall) -> Self {
        Self {
            message_seq: row.message_seq,
            call_index: row.call_index,
            tool_name: row.tool_name,
            arguments: row.arguments,
            status: row.status,
            result_excerpt: row.result_excerpt,
            error: row.error,
            created_at: row.created_at,
        }
    }
}

/// `POST / PUT /api/v1/ai/prompt-templates`.
#[derive(Debug, Deserialize)]
pub struct AiPromptTemplateUpsert {
    pub name: String,
    pub system_prompt: String,
}

impl AiPromptTemplateUpsert {
    pub fn into_parts(self) -> Result<(String, String), ApiError> {
        let name = self.name.trim().to_string();
        if name.is_empty() || name.chars().count() > MAX_TEMPLATE_NAME_CHARS {
            return Err(ApiError::bad_request(
                "template name must be 1-64 characters",
            ));
        }
        let prompt = self.system_prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(ApiError::bad_request("system_prompt must not be empty"));
        }
        if prompt.len() > MAX_PROMPT_BYTES {
            return Err(ApiError::bad_request(
                "system_prompt must be at most 16 KiB",
            ));
        }
        Ok((name, prompt))
    }
}

#[derive(Debug, Serialize)]
pub struct AiPromptTemplateDto {
    pub id: String,
    pub name: String,
    pub system_prompt: String,
    pub version: i32,
    pub builtin: bool,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub struct AiPromptTemplateListDto {
    pub items: Vec<AiPromptTemplateDto>,
}

impl From<platform_storage::AiPromptTemplate> for AiPromptTemplateDto {
    fn from(row: platform_storage::AiPromptTemplate) -> Self {
        Self {
            id: row.id,
            name: row.name,
            system_prompt: row.system_prompt,
            version: row.version,
            builtin: false,
            created_at: Some(row.created_at),
            updated_at: Some(row.updated_at),
        }
    }
}
