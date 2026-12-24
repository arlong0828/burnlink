//! Append-only trails. Details are JSON built by the caller and must never contain tokens,
//! share codes, report text or addresses.

use sqlx::{Executor, MySql};

pub struct AuditEntry<'a> {
    pub admin_id: u64,
    pub action: &'static str,
    pub target: &'a [u8],
    pub request_id: &'a str,
    pub reason: &'a str,
    /// JSON object.
    pub safe_diff: String,
}

/// Must run in the transaction of the change it describes.
pub async fn record<'c>(
    executor: impl Executor<'c, Database = MySql>,
    entry: AuditEntry<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_logs (admin_id, action, target_resource_id, request_id, reason, safe_diff) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(entry.admin_id)
    .bind(entry.action)
    .bind(entry.target.to_vec())
    .bind(entry.request_id)
    .bind(entry.reason)
    .bind(entry.safe_diff)
    .execute(executor)
    .await
    .map(|_| ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

pub async fn security_event<'c>(
    executor: impl Executor<'c, Database = MySql>,
    event: &'static str,
    severity: Severity,
    request_id: &str,
    safe_details: String,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO security_events (event_type, severity, request_id, safe_details) VALUES (?, ?, ?, ?)",
    )
    .bind(event)
    .bind(match severity {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Critical => "critical",
    })
    .bind(request_id)
    .bind(safe_details)
    .execute(executor)
    .await
    .map(|_| ())
}
