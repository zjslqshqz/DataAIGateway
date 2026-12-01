//! AI session workspace storage (`interfaces.md §57`).
//!
//! Sessions are private to their creator (`user_id`) inside a tenant; the
//! repository never exposes another user's rows. Messages only store user and
//! assistant text — model request bodies and raw tool results stay out of the
//! database (tool calls keep an excerpt only).

use chrono::{DateTime, Utc};
use platform_core::PlatformError;
use serde_json::Value;
use sqlx::PgPool;

/// One conversation session.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AiSession {
    pub id: String,
    pub tenant_id: String,
    pub user_id: String,
    pub title: String,
    pub context: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for a new session.
#[derive(Debug, Clone)]
pub struct NewAiSession {
    pub id: String,
    pub tenant_id: String,
    pub user_id: String,
    pub title: String,
    pub context: Value,
}

/// List row (no context payload).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AiSessionSummary {
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One stored message.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AiMessage {
    pub session_id: String,
    pub seq: i64,
    pub role: String,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

/// Input for one tool-call record.
#[derive(Debug, Clone)]
pub struct NewToolCall<'a> {
    pub message_seq: i64,
    pub call_index: i32,
    pub tool_name: &'a str,
    pub arguments: Value,
    pub status: &'a str,
    pub result_excerpt: Option<&'a str>,
    pub error: Option<&'a str>,
}

/// One stored tool call.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AiToolCall {
    pub session_id: String,
    pub message_seq: i64,
    pub call_index: i32,
    pub tool_name: String,
    pub arguments: Value,
    pub status: String,
    pub result_excerpt: Option<String>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Tenant prompt template.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AiPromptTemplate {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    pub system_prompt: String,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for a new template.
#[derive(Debug, Clone)]
pub struct NewAiPromptTemplate {
    pub id: String,
    pub tenant_id: String,
    pub name: String,
    pub system_prompt: String,
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

/// Repository over the four `024_ai_sessions.sql` tables.
#[derive(Clone)]
pub struct AiSessionRepo {
    pool: PgPool,
}

impl AiSessionRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create(&self, new: &NewAiSession) -> Result<AiSession, PlatformError> {
        let row = sqlx::query_as::<_, AiSession>(
            "INSERT INTO ai_sessions (id, tenant_id, user_id, title, context) \
             VALUES ($1, $2, $3, $4, $5) RETURNING *",
        )
        .bind(&new.id)
        .bind(&new.tenant_id)
        .bind(&new.user_id)
        .bind(&new.title)
        .bind(&new.context)
        .fetch_one(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn get(
        &self,
        tenant_id: &str,
        user_id: &str,
        id: &str,
    ) -> Result<Option<AiSession>, PlatformError> {
        let row = sqlx::query_as::<_, AiSession>(
            "SELECT * FROM ai_sessions WHERE tenant_id = $1 AND user_id = $2 AND id = $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn list(
        &self,
        tenant_id: &str,
        user_id: &str,
        limit: i64,
    ) -> Result<Vec<AiSessionSummary>, PlatformError> {
        let rows = sqlx::query_as::<_, AiSessionSummary>(
            "SELECT id, title, created_at, updated_at FROM ai_sessions \
             WHERE tenant_id = $1 AND user_id = $2 \
             ORDER BY updated_at DESC, id DESC LIMIT $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn count(&self, tenant_id: &str, user_id: &str) -> Result<i64, PlatformError> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*)::BIGINT FROM ai_sessions WHERE tenant_id = $1 AND user_id = $2",
        )
        .bind(tenant_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    pub async fn delete(
        &self,
        tenant_id: &str,
        user_id: &str,
        id: &str,
    ) -> Result<bool, PlatformError> {
        let result = sqlx::query(
            "DELETE FROM ai_sessions WHERE tenant_id = $1 AND user_id = $2 AND id = $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn touch(
        &self,
        tenant_id: &str,
        user_id: &str,
        id: &str,
    ) -> Result<(), PlatformError> {
        sqlx::query(
            "UPDATE ai_sessions SET updated_at = NOW() \
             WHERE tenant_id = $1 AND user_id = $2 AND id = $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Append one message; `seq` starts at 1 and is contiguous per session.
    ///
    /// The `MAX(seq)+1` insert assumes one writer per session (the UI sends one
    /// message at a time); a concurrent append would hit the primary key and
    /// surface as a database error rather than silently reordering history.
    pub async fn append_message(
        &self,
        session_id: &str,
        role: &str,
        content: &str,
    ) -> Result<i64, PlatformError> {
        let seq = sqlx::query_scalar::<_, i64>(
            "INSERT INTO ai_messages (session_id, seq, role, content) \
             SELECT $1, COALESCE(MAX(seq), 0) + 1, $2, $3 FROM ai_messages WHERE session_id = $1 \
             RETURNING seq",
        )
        .bind(session_id)
        .bind(role)
        .bind(content)
        .fetch_one(&self.pool)
        .await?;
        Ok(seq)
    }

    pub async fn list_messages(&self, session_id: &str) -> Result<Vec<AiMessage>, PlatformError> {
        let rows = sqlx::query_as::<_, AiMessage>(
            "SELECT * FROM ai_messages WHERE session_id = $1 ORDER BY seq ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn append_tool_call(
        &self,
        session_id: &str,
        call: &NewToolCall<'_>,
    ) -> Result<(), PlatformError> {
        sqlx::query(
            "INSERT INTO ai_tool_calls \
             (session_id, message_seq, call_index, tool_name, arguments, status, result_excerpt, error) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(session_id)
        .bind(call.message_seq)
        .bind(call.call_index)
        .bind(call.tool_name)
        .bind(&call.arguments)
        .bind(call.status)
        .bind(call.result_excerpt)
        .bind(call.error)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_tool_calls(
        &self,
        session_id: &str,
    ) -> Result<Vec<AiToolCall>, PlatformError> {
        let rows = sqlx::query_as::<_, AiToolCall>(
            "SELECT * FROM ai_tool_calls WHERE session_id = $1 \
             ORDER BY message_seq ASC, call_index ASC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn list_templates(
        &self,
        tenant_id: &str,
    ) -> Result<Vec<AiPromptTemplate>, PlatformError> {
        let rows = sqlx::query_as::<_, AiPromptTemplate>(
            "SELECT * FROM ai_prompt_templates WHERE tenant_id = $1 ORDER BY name ASC",
        )
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn get_template(
        &self,
        tenant_id: &str,
        id: &str,
    ) -> Result<Option<AiPromptTemplate>, PlatformError> {
        let row = sqlx::query_as::<_, AiPromptTemplate>(
            "SELECT * FROM ai_prompt_templates WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn create_template(
        &self,
        new: &NewAiPromptTemplate,
    ) -> Result<AiPromptTemplate, PlatformError> {
        let result = sqlx::query_as::<_, AiPromptTemplate>(
            "INSERT INTO ai_prompt_templates (id, tenant_id, name, system_prompt) \
             VALUES ($1, $2, $3, $4) RETURNING *",
        )
        .bind(&new.id)
        .bind(&new.tenant_id)
        .bind(&new.name)
        .bind(&new.system_prompt)
        .fetch_one(&self.pool)
        .await;
        match result {
            Ok(row) => Ok(row),
            Err(error) if is_unique_violation(&error) => Err(PlatformError::Conflict(
                "prompt template name is already in use".into(),
            )),
            Err(error) => Err(error.into()),
        }
    }

    /// Replace name + prompt and bump `version`; `None` when not found.
    pub async fn update_template(
        &self,
        tenant_id: &str,
        id: &str,
        name: &str,
        system_prompt: &str,
    ) -> Result<Option<AiPromptTemplate>, PlatformError> {
        let result = sqlx::query_as::<_, AiPromptTemplate>(
            "UPDATE ai_prompt_templates \
             SET name = $3, system_prompt = $4, version = version + 1, updated_at = NOW() \
             WHERE tenant_id = $1 AND id = $2 RETURNING *",
        )
        .bind(tenant_id)
        .bind(id)
        .bind(name)
        .bind(system_prompt)
        .fetch_optional(&self.pool)
        .await;
        match result {
            Ok(row) => Ok(row),
            Err(error) if is_unique_violation(&error) => Err(PlatformError::Conflict(
                "prompt template name is already in use".into(),
            )),
            Err(error) => Err(error.into()),
        }
    }

    pub async fn delete_template(&self, tenant_id: &str, id: &str) -> Result<bool, PlatformError> {
        let result =
            sqlx::query("DELETE FROM ai_prompt_templates WHERE tenant_id = $1 AND id = $2")
                .bind(tenant_id)
                .bind(id)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }
}
