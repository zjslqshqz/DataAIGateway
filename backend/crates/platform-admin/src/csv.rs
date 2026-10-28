//! Audit-log CSV rendering for `GET /api/v1/audit/logs/export` (BE-10).
//!
//! The export is a plain `text/csv` attachment — **not** the JSON envelope
//! (`docs/interfaces.md` §3).

use platform_storage::AuditLog;

const HEADER: &str =
    "id,created_at,tenant_id,user_id,tool_name,datasource_id,duration_ms,result_rows,status,params";

/// Render audit rows as CSV with a header row. `params` is embedded as compact
/// JSON; every field is quoted and internal quotes are doubled (RFC 4180).
pub fn render_audit_csv(logs: &[AuditLog]) -> String {
    let mut out = String::with_capacity(HEADER.len() + 1 + logs.len() * 96);
    out.push_str(HEADER);
    out.push_str("\r\n");
    for log in logs {
        let fields = [
            log.id.to_string(),
            log.created_at.to_rfc3339(),
            log.tenant_id.clone(),
            log.user_id.clone().unwrap_or_default(),
            log.tool_name.clone(),
            log.datasource_id.clone().unwrap_or_default(),
            log.duration_ms.map(|v| v.to_string()).unwrap_or_default(),
            log.result_rows.map(|v| v.to_string()).unwrap_or_default(),
            log.status.clone(),
            log.params
                .as_ref()
                .map(|p| p.to_string())
                .unwrap_or_default(),
        ];
        for (i, field) in fields.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_csv_field(&mut out, field);
        }
        out.push_str("\r\n");
    }
    out
}

/// Quote a field and double any embedded quotes so a value containing commas,
/// quotes or newlines cannot break the row layout.
fn push_csv_field(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn log(params: Option<serde_json::Value>) -> AuditLog {
        AuditLog {
            id: 7,
            tenant_id: "t1".into(),
            user_id: Some("u1".into()),
            tool_name: "execute_query".into(),
            datasource_id: Some("ds-a".into()),
            params,
            result_rows: Some(12),
            duration_ms: Some(34),
            status: "ok".into(),
            error_reason: None,
            username: None,
            created_at: chrono::Utc
                .with_ymd_and_hms(2026, 10, 14, 10, 0, 0)
                .unwrap(),
        }
    }

    #[test]
    fn header_and_row_present() {
        let csv = render_audit_csv(&[log(None)]);
        assert!(csv.starts_with(HEADER));
        assert!(csv.contains("\"execute_query\""));
        assert!(csv.contains("\"t1\""));
        assert_eq!(csv.lines().count(), 2);
    }

    #[test]
    fn embedded_quotes_are_escaped() {
        let csv = render_audit_csv(&[log(Some(serde_json::json!({"q": "a\"b"})))]);
        // Every inner quote is doubled so the row keeps its column structure.
        assert!(csv.contains("\"\""));
        assert!(csv.contains("a"));
    }
}
